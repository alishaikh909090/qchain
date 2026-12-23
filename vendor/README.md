# Changed copies of libraries

`tiny_http` is version 0.12.0 from crates.io (MIT or Apache-2.0) with one changed condition in `src/util/task_pool.rs`,
marked with `qchain:`. As published, it hands a connection to an idle thread even when that thread already has one waiting.
On a node that has just started, four threads are idle; a browser opens six connections at once, and two of them were not
answered until another one closed. `burst_of_connections_is_answered` in `src/api.rs` tests it. `Cargo.toml` only gained a
`[lints.rust]` section, so that the build shows no warnings of a library. Everything else is as published:

    diff -r vendor/tiny_http ~/.cargo/registry/src/*/tiny_http-0.12.0

The copy can go when a release of tiny_http has the fix. `cargo audit` reads versions from crates.io only, so watch advisories
for tiny_http 0.12.0 by hand.
