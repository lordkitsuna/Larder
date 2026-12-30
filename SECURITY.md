# Security policy

## Supported versions
Larder has no releases yet. Security fixes go to the `main` branch.

## Reporting a vulnerability
Please report vulnerabilities privately, through GitHub's
[private vulnerability reporting](https://github.com/lordkitsuna/Larder/security/advisories/new).
Don't use a public issue.

Include:
- what an attacker can do, and what they need first (an account, a share
  link, nothing);
- steps or a request that shows it;
- the commit or version you tested.

You should get an answer within a week. Once a fix is ready, the advisory
is published with credit to you, unless you'd rather not be named.

## Scope
These count as vulnerabilities, for example:
- reading or changing files without permission;
- getting past sign-in, two-factor sign-in or a share link's password;
- the server learning an encrypted library's password or contents;
- scripts running in Larder's pages;
- ways to exhaust the server's memory or disk with little effort.

Problems that need a compromised server, database or administrator account
are out of scope. So are settings used against what
[docs/INSTALL.md](docs/INSTALL.md) and `larder.example.toml` say, for
example `trust_proxy = true` with no proxy in front.
