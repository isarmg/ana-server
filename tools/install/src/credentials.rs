//! Credential parameters come from the current policy, never a server crate.
use crate::contracts::Credentials;
use anyhow::{Context, ensure};
use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{PasswordHash, PasswordHasher, SaltString},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

/// The setup channel is one bounded UTF-8 line, not a CLI argument. Neither
/// the input buffer nor the validated password can be displayed or serialized.
pub(crate) struct Password(Zeroizing<String>);

impl Password {
    pub fn prompt() -> anyhow::Result<Self> {
        use rustix::termios::{self, LocalModes, OptionalActions, Termios};
        use std::io::{self, BufRead, IsTerminal, Read, Write};
        let stdin = io::stdin();
        if !stdin.is_terminal() {
            return Self::read(stdin.lock());
        }
        struct Echo(Termios);
        impl Drop for Echo {
            fn drop(&mut self) {
                let _ = termios::tcsetattr(io::stdin(), OptionalActions::Now, &self.0);
                eprintln!();
            }
        }
        let original = termios::tcgetattr(&stdin)?;
        let mut hidden = original.clone();
        hidden
            .local_modes
            .remove(LocalModes::ECHO | LocalModes::ECHONL);
        termios::tcsetattr(&stdin, OptionalActions::Now, &hidden)?;
        let _restore = Echo(original);
        eprint!("Administrator password: ");
        io::stderr().flush()?;
        let mut line = Zeroizing::new(Vec::with_capacity(4097));
        stdin.lock().take(4097).read_until(b'\n', &mut line)?;
        ensure!(
            line.last() == Some(&b'\n'),
            "incomplete or oversized password input"
        );
        Self::read(line.as_slice())
    }

    pub fn read(input: impl std::io::Read) -> anyhow::Result<Self> {
        use std::io::Read;
        const LIMIT: usize = 4096;
        let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
        input.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= LIMIT, "password input exceeds its bound");
        let line = std::str::from_utf8(&bytes).context("password input must be UTF-8")?;
        let value = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        ensure!(!value.contains(['\r', '\n']), "password must be one line");
        Ok(Self(Zeroizing::new(value.to_owned())))
    }
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

#[test]
fn setup_input_is_one_bounded_line_without_trimming() {
    for value in ["  sample ", "  sample \n", "  sample \r\n"] {
        assert_eq!(
            Password::read(value.as_bytes()).unwrap().expose(),
            "  sample "
        );
    }
    for invalid in [b"one\ntwo".as_slice(), b"\xff", b"sample\r", &[b'a'; 4097]] {
        assert!(Password::read(invalid).is_err());
    }
}

pub fn canonical_username(policy: &Credentials, value: &str) -> anyhow::Result<String> {
    let rule = &policy.username;
    ensure!(
        rule.normalization == "none-require-canonical"
            && rule.reject_ascii_control
            && !value.is_empty()
            && value.len() <= rule.maximum_bytes
            && value.is_ascii()
            && !value.bytes().any(|byte| byte.is_ascii_control()),
        "invalid administrator username"
    );
    let pattern = regex::RegexBuilder::new(&rule.pattern)
        .size_limit(64 * 1024)
        .nest_limit(32)
        .build()?;
    ensure!(
        (rule.minimum_bytes..=rule.maximum_bytes).contains(&value.len())
            && pattern
                .find(value)
                .is_some_and(|matched| matched.start() == 0 && matched.end() == value.len()),
        "administrator username violates current policy"
    );
    Ok(value.to_owned())
}

pub fn validate_password(policy: &Credentials, value: &str) -> anyhow::Result<()> {
    ensure!(
        policy.password.encoding == "ascii-graphic"
            && (policy.password.minimum_bytes..=policy.password.maximum_bytes)
                .contains(&value.len())
            && value.bytes().all(|byte| byte.is_ascii_graphic()),
        "password violates current policy"
    );
    Ok(())
}

fn argon(policy: &Credentials) -> anyhow::Result<Argon2<'static>> {
    let p = &policy.argon2;
    ensure!(
        p.algorithm == "argon2id" && p.version == 19,
        "unsupported current password algorithm"
    );
    Ok(Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(
            p.memory_kib,
            p.iterations,
            p.parallelism,
            Some(p.output_bytes),
        )
        .map_err(|error| anyhow::anyhow!("invalid current password policy: {error}"))?,
    ))
}

pub fn random(bytes: usize) -> anyhow::Result<Vec<u8>> {
    ensure!(
        (1..=4096).contains(&bytes),
        "random material exceeds its bound"
    );
    let mut value = vec![0; bytes];
    getrandom::fill(&mut value)
        .map_err(|_| anyhow::anyhow!("operating system random source failed"))?;
    Ok(value)
}

pub fn identifier(policy: &Credentials) -> anyhow::Result<String> {
    ensure!(
        policy.administrator_id_format == "base64url-no-pad",
        "unsupported identifier format"
    );
    let value = URL_SAFE_NO_PAD.encode(random(policy.identifier_random_bytes)?);
    ensure!(
        value.len() <= policy.identifier_max_bytes,
        "identifier exceeds policy bound"
    );
    Ok(value)
}

pub fn hash_password(policy: &Credentials, password: &str) -> anyhow::Result<String> {
    validate_password(policy, password)?;
    let salt = SaltString::encode_b64(&random(policy.argon2.salt_bytes)?)
        .map_err(|_| anyhow::anyhow!("salt encoding failed"))?;
    argon(policy)?
        .hash_password(password.as_bytes(), &salt)
        .map(|value| value.to_string())
        .map_err(|_| anyhow::anyhow!("password hashing failed"))
}

pub fn check_hash(policy: &Credentials, value: &str) -> anyhow::Result<()> {
    let hash =
        PasswordHash::new(value).map_err(|_| anyhow::anyhow!("invalid password encoding"))?;
    let p = &policy.argon2;
    let mut salt_bytes = [0u8; 64];
    ensure!(
        hash.algorithm.as_str() == p.algorithm
            && hash.version == Some(p.version)
            && hash.params.as_str()
                == format!("m={},t={},p={}", p.memory_kib, p.iterations, p.parallelism)
            && hash
                .salt
                .and_then(|salt| salt.decode_b64(&mut salt_bytes).ok())
                .is_some_and(|salt| salt.len() == p.salt_bytes)
            && hash
                .hash
                .as_ref()
                .is_some_and(|value| value.len() == p.output_bytes),
        "stored password violates current policy"
    );
    Ok(())
}

pub fn verify_examples(policy: &Credentials) -> anyhow::Result<()> {
    let _ = argon(policy)?;
    ensure!(
        !policy.cases.is_empty(),
        "credential policy lacks validation examples"
    );
    for case in &policy.cases {
        let checked = (|| -> anyhow::Result<String> {
            validate_password(policy, &case.password)?;
            canonical_username(policy, &case.username)
        })();
        ensure!(
            checked.is_ok() == case.valid,
            "credential implementation disagrees with validation example"
        );
        if case.valid {
            ensure!(
                Some(checked.context("credential example failed")?) == case.normalized_username,
                "username normalization disagrees with validation example"
            );
        }
    }
    Ok(())
}
