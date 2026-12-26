# Reporting a security flaw

qchain is a prototype. It has not been audited, its coins have no value, and there is no reward for finding a flaw. Reports are welcome all the same.

- If a flaw could stop the test network, make coins or take keys: do not describe it in a public issue. On GitHub open **Security → Report a vulnerability** of this repository. If that button is not there, open an issue that only
  asks for a private way to send a report.
- Anything else: an issue.

Helpful: the version (`qchain --version`), what you did, what happened, and a test or an input that shows it.

Only the newest version gets fixes. Attack your own network (`./testnet.sh` starts one), not somebody else's nodes.

What the design assumes and what is known to be missing: [docs/SECURITY.md](docs/SECURITY.md). Every flaw found so far, and those still open: [docs/AUDIT_PREP.md](docs/AUDIT_PREP.md).
