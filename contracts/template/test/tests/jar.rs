//! Build the contract first (../build.sh), then: cargo test --release
use qchain::local::{FEE, Input, Local};

fn jar() -> Vec<u8> {
    std::fs::read("../jar.wasm").expect("run build.sh first")
}

#[test]
fn describes_itself_correctly() {
    assert_eq!(qchain::about::check(&jar()), Vec::<String>::new());
}

#[test]
fn takes_tips_and_pays_its_owner() {
    let mut chain = Local::new();
    let jar = chain.deploy("alice", &jar(), Input::new()).unwrap();
    let r = chain.call("bob", jar, "put", Input::new(), 500);
    assert!(r.ok, "{}", r.error);
    assert_eq!(chain.balance(&jar), 500);
    assert_eq!(chain.number(jar, "total", Input::new()), 500);

    let before = chain.balance(&chain.address("alice"));
    assert!(
        chain
            .call("alice", jar, "take", Input::new().u64(300), 0)
            .ok
    );
    assert_eq!(chain.balance(&chain.address("alice")), before + 300 - FEE);
    assert_eq!(chain.balance(&jar), 200);
}

/// The more important half: what must not work.
#[test]
fn refuses() {
    let mut chain = Local::new();
    let jar = chain.deploy("alice", &jar(), Input::new()).unwrap();
    assert!(chain.call("bob", jar, "put", Input::new(), 500).ok);
    for (who, method, input, coins, why) in [
        (
            "bob",
            "take",
            Input::new().u64(1),
            0,
            "only who made the jar can do this",
        ),
        (
            "alice",
            "take",
            Input::new().u64(501),
            0,
            "there is not that much in the jar",
        ),
        (
            "alice",
            "take",
            Input::new().u64(1),
            9,
            "this call takes no coins",
        ),
        ("alice", "take", Input::new(), 0, "input too short"),
        (
            "alice",
            "take",
            Input::new().u64(1).u64(1),
            0,
            "unexpected extra input",
        ),
        ("bob", "put", Input::new(), 0, "send some coins along"),
    ] {
        let r = chain.call(who, jar, method, input, coins);
        assert_eq!(r.error, format!("abort: {why}"));
        assert_eq!(chain.balance(&jar), 500, "a refused call changes nothing");
    }
}
