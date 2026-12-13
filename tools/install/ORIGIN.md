# Ana lifecycle and release tooling

Ana's service-account lifecycle is compiled into `ana-server`. It replaces
the separate setup executable and the privileged host installer. Deployment,
service accounts, directories and systemd configuration belong to the operator.

The release checks, dependency inventory, license tooling and parts of the
offline data-validation code are modified derivatives of XSSI commit
`ba777ea4a8226afe5eca18dc301acab7725ab8cd` (Apache-2.0). The original XCSC
source attribution and license are preserved in `src/support/` for provenance.
These are source acknowledgments, not separate runtime dependencies.
