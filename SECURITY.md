# Security Policy

## Supported versions

Only the latest release is supported with security fixes.

| Version | Supported          |
| ------- | ------------------ |
| 0.1.x   | :white_check_mark: |
| < 0.1   | :x:                |

## Reporting a vulnerability

**Please do not open a public issue for security problems.**

Report vulnerabilities privately through GitHub's private vulnerability
reporting on the [Security tab](https://github.com/phamhuulocforwork/termicrab/security/advisories/new)
of the repository (Security Advisories). Maintainers are notified directly
and the report stays private until an advisory is published.

A good report includes:

- The affected version (or commit) and platform,
- Steps to reproduce, or a minimal proof of concept,
- The impact you believe it has (for example: vault disclosure, host key
  bypass, command execution),
- Any logs or crash output (with secrets removed).

## What to expect

- We aim to acknowledge reports within about 7 days.
- This is a best-effort, single-maintainer project: there is no bug bounty,
  but we are happy to credit reporters in the published advisory unless you
  prefer to stay anonymous.

## Scope

Termicrab handles credentials, so these areas are especially interesting:

- The encrypted vault (Argon2id key derivation, AES-256-GCM) and the master
  password flow,
- Host key verification (`known_hosts`, trust-on-first-use),
- Handling of passwords, private keys and passphrases in memory or logs,
- The self-update path.

Already known limitations (see the README) such as missing keyboard-interactive
authentication or untested platforms are not vulnerabilities by themselves,
but reports about them are still welcome as regular issues.
