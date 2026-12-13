# Installer support provenance

The original safeguards came from [XCSC commit 6fca4299f5c34a79db1c7bd4e889b418d2a58e2d](https://github.com/isarmg/xcsc/tree/6fca4299f5c34a79db1c7bd4e889b418d2a58e2d). This directory now retains historical attribution and the [Apache-2.0 license](LICENSE), not a compiled library. Ana Server implements its own bounded password input, atomic database publication, manifest identity checks, defensive SQLite connection and v1 schema verifier. The v1 framing, metadata layout and compatibility vectors intentionally preserve the existing database contract.
