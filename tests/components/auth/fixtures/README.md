# Auth test inputs

These are synthetic inputs for Auth tests, not operational credentials or
configuration. Never use the signing key outside tests.

- `test-only-rsa.pem` is the test signing key used by the local mock identity
  provider in `components/auth/src/tests.rs`.
- `jwks.json` contains its matching public key, identified as `test-only`.
- `account-data/usage.json` exercises lossless usage-data handling; its
  [README](account-data/README.md) records the synthetic fields and provenance.

The signing key matches the previously reviewed public fixture. Its SHA-256 is
`d1d6e099057be229a9df0c605f735818fad3713807db95c1d5aa53d238540aaf`.
Publication approval is for this exact path and content, not arbitrary PEM files.
Replacing the key requires reviewing both it and the matching JWKS and updating
the publication hash approval.
