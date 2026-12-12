# BoardProof Security Policy

## Report a vulnerability

[Submit a private vulnerability report](https://github.com/tymm0/boardproof/security/advisories/new)
if you suspect a security issue in the CLI, KiCad plugin, report viewer, GitHub
Action, or release packages. Examples include a crafted project overwriting
unrelated files, a generated report running untrusted code, or the Action
publishing design data without permission.

Keep the details out of public issues, discussions, and pull requests. If you
are unsure whether the problem has security implications, report it privately.

Please include what you know about the following.

- The affected component, version or commit, operating system, and KiCad version
  where relevant.
- What triggers the problem, what access is needed, and the potential impact.
- Steps to reproduce it using a minimal synthetic example, if possible.

Remove secrets, personal information, private paths, and proprietary design
data. A written description is enough to start if you cannot share a file.

## Versions and disclosure

Reports are welcome for `main` and published builds. If you found the issue on
an older build, include its version even if you cannot retest it. Maintainers
use the private report to discuss impact, affected versions, fixes, and when
to publish details. Please coordinate disclosure there.

For ordinary bugs, false positives, and missed findings with no security
impact, use the [public issue forms](https://github.com/tymm0/boardproof/issues/new/choose).
