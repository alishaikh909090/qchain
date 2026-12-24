//! What a contract says about itself: a text in its WebAssembly file (custom section `qchain.about`) that names its methods and
//! their arguments, so that pages and commands can ask for them by name. The format is in contracts/ABOUT.md.
//!
//! It is only read and shown. It is not consensus: the chain neither needs it nor checks it, and a contract can say anything.
//! The bytes come from strangers, so nothing here may panic, and what does not follow the format is `None` or an error.

use crate::tokens::hidden;

/// The name of the section.
pub const SECTION: &str = "qchain.about";
/// The first line of the text.
pub const FIRST: &str = "qchain-about 1";
const MAX_TEXT: usize = 8 * 1024;
const MAX_METHODS: usize = 64;
const MAX_FIELDS: usize = 16;

/// How the bytes of an argument or a result are to be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// one byte
    U8,
    /// 8 bytes, little-endian
    U64,
    /// a u64 that is an amount of the chain's coins
    Coins,
    /// a u64 that is the height of a block
    Block,
    /// 32 bytes
    Address,
    /// 32 bytes that are not an address
    Hash,
    /// UTF-8 up to the end
    Text,
    /// anything up to the end
    Bytes,
}
impl Kind {
    const ALL: [(&'static str, Kind); 8] = [
        ("u8", Kind::U8),
        ("u64", Kind::U64),
        ("coins", Kind::Coins),
        ("block", Kind::Block),
        ("address", Kind::Address),
        ("hash", Kind::Hash),
        ("text", Kind::Text),
        ("bytes", Kind::Bytes),
    ];
    pub fn name(self) -> &'static str {
        Kind::ALL.iter().find(|(_, k)| *k == self).unwrap().0
    }
    /// How many bytes it takes; `None`: all that are left.
    pub fn size(self) -> Option<usize> {
        match self {
            Kind::U8 => Some(1),
            Kind::U64 | Kind::Coins | Kind::Block => Some(8),
            Kind::Address | Kind::Hash => Some(32),
            Kind::Text | Kind::Bytes => None,
        }
    }
}

/// How often the last field comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Times {
    Once,
    /// `?`: once or not at all
    Maybe,
    /// `*`: any number of times, up to the end
    Many,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub kind: Kind,
    pub times: Times,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Method {
    pub name: String,
    /// `write`: it changes something and needs a transaction
    pub writes: bool,
    /// `+coins`: coins are sent along
    pub coins: bool,
    pub args: Vec<Field>,
    pub returns: Vec<Field>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub text: String,
    pub methods: Vec<Method>,
}

/// A number as WebAssembly writes it (LEB128), and what comes after it.
fn leb(b: &[u8]) -> Option<(usize, &[u8])> {
    let mut n = 0u64;
    for (i, x) in b.iter().take(5).enumerate() {
        n |= ((x & 0x7f) as u64) << (7 * i);
        if x & 0x80 == 0 {
            return Some((usize::try_from(n).ok()?, &b[i + 1..]));
        }
    }
    None
}
fn cut(b: &[u8], n: usize) -> Option<(&[u8], &[u8])> {
    (n <= b.len()).then(|| b.split_at(n))
}
/// The content of every section, in order: its number and its bytes. Ends at the first thing that is not one.
fn sections(code: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = code.strip_prefix(b"\0asm\x01\0\0\0").unwrap_or(&[]);
    std::iter::from_fn(move || {
        let (id, b) = rest.split_first()?;
        let (n, b) = leb(b)?;
        let (body, after) = cut(b, n)?;
        rest = after;
        Some((*id, body))
    })
}
/// The text in a contract's file, if there is one.
pub fn section(code: &[u8]) -> Option<&[u8]> {
    sections(code).find_map(|(id, body)| {
        let (n, b) = leb(body).filter(|_| id == 0)?;
        let (name, text) = cut(b, n)?;
        (name == SECTION.as_bytes()).then_some(text)
    })
}
/// The names of the functions a contract's file exports: its methods.
pub fn exports(code: &[u8]) -> Vec<String> {
    let mut out = vec![];
    let Some((_, body)) = sections(code).find(|(id, _)| *id == 7) else {
        return out;
    };
    let Some((count, mut b)) = leb(body) else {
        return out;
    };
    for _ in 0..count {
        let Some((name, kind, after)) = (|| {
            let (n, b) = leb(b)?;
            let (name, b) = cut(b, n)?;
            let (kind, b) = b.split_first()?;
            Some((name, *kind, leb(b)?.1))
        })() else {
            break;
        };
        b = after;
        if kind == 0 {
            out.push(String::from_utf8_lossy(name).into());
        }
    }
    out
}

fn word(s: &str) -> Result<String, String> {
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    if (1..=64).contains(&s.len()) && s.chars().all(ok) {
        Ok(s.into())
    } else {
        Err(format!("\"{s}\" is not a name: use a to z, 0 to 9 and _"))
    }
}
/// `name type, name type`, or nothing.
fn fields(s: &str) -> Result<Vec<Field>, String> {
    if s.trim().is_empty() {
        return Ok(vec![]);
    }
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() > MAX_FIELDS {
        return Err(format!("more than {MAX_FIELDS} fields"));
    }
    let mut out: Vec<Field> = vec![];
    for (i, p) in parts.iter().enumerate() {
        let Some((name, kind)) = p.trim().split_once(' ') else {
            return Err(format!("\"{}\" needs a name and a type", p.trim()));
        };
        let kind = kind.trim();
        let (kind, times) = match kind.strip_suffix(['?', '*']) {
            Some(k) if kind.ends_with('?') => (k, Times::Maybe),
            Some(k) => (k, Times::Many),
            None => (kind, Times::Once),
        };
        let Some((_, kind)) = Kind::ALL.iter().find(|(n, _)| *n == kind) else {
            return Err(format!("there is no type \"{kind}\""));
        };
        let open = kind.size().is_none() || times != Times::Once;
        if open && i + 1 < parts.len() {
            return Err(format!("\"{}\" can only be the last one", p.trim()));
        }
        if kind.size().is_none() && times != Times::Once {
            return Err("text and bytes go to the end anyway: no ? or *".into());
        }
        let name = word(name)?;
        if out.iter().any(|f| f.name == name) {
            return Err(format!("\"{name}\" is there twice"));
        }
        out.push(Field {
            name,
            kind: *kind,
            times,
        });
    }
    Ok(out)
}
/// `read name(args) -> results: text` or `write name(args) +coins -> results: text`
fn method(writes: bool, line: &str) -> Result<Method, String> {
    let (name, rest) = line.split_once('(').ok_or("a method needs ( )")?;
    let (args, rest) = rest.split_once(')').ok_or("a method needs ( )")?;
    let (head, text) = rest.split_once(':').unwrap_or((rest, ""));
    let (coins, returns) = head.split_once("->").unwrap_or((head, ""));
    let coins = match coins.trim() {
        "" => false,
        "+coins" if writes => true,
        "+coins" => return Err("a method that only reads takes no coins".into()),
        other => return Err(format!("\"{other}\" is not expected here")),
    };
    Ok(Method {
        name: word(name.trim())?,
        writes,
        coins,
        args: fields(args)?,
        returns: fields(returns)?,
        text: text.trim().into(),
    })
}

/// Reads the text of a section. The error says which line is wrong.
pub fn parse(text: &[u8]) -> Result<About, String> {
    if text.len() > MAX_TEXT {
        return Err(format!("the text is longer than {MAX_TEXT} bytes"));
    }
    let text = std::str::from_utf8(text).map_err(|_| "it is not UTF-8 text")?;
    let mut lines = text.lines().enumerate();
    if lines.next().map(|(_, l)| l.trim_end()) != Some(FIRST) {
        return Err(format!("the first line must be \"{FIRST}\""));
    }
    let mut about = About {
        text: String::new(),
        methods: vec![],
    };
    for (i, line) in lines {
        let at = |e: String| format!("line {}: {e}", i + 1);
        if line.chars().any(hidden) {
            return Err(at("characters that cannot be seen".into()));
        }
        let line = line.trim();
        let m = match line.split_once(' ') {
            Some(("read", m)) if m.contains('(') => method(false, m),
            Some(("write", m)) if m.contains('(') => method(true, m),
            _ if line.is_empty() => continue,
            _ if about.methods.is_empty() => {
                if !about.text.is_empty() {
                    about.text.push(' ');
                }
                about.text.push_str(line);
                continue;
            }
            _ => Err("a method begins with read or write".into()),
        }
        .map_err(at)?;
        if about.methods.iter().any(|x| x.name == m.name) {
            return Err(at(format!("\"{}\" is there twice", m.name)));
        }
        about.methods.push(m);
        if about.methods.len() > MAX_METHODS {
            return Err(at(format!("more than {MAX_METHODS} methods")));
        }
    }
    Ok(about)
}

/// What the file says, if it follows the format. Methods the file does not have are left out.
pub fn of(code: &[u8]) -> Option<About> {
    let mut about = parse(section(code)?).ok()?;
    let have = exports(code);
    about.methods.retain(|m| have.contains(&m.name));
    Some(about)
}

/// The example contract that has exactly this code (SHA3-256): its name and a version of qchain that has it (contracts/known.txt).
/// Unlike a description this is not the contract's claim: another code has another hash.
pub fn known(code_hash: &[u8; 32]) -> Option<(&'static str, &'static str)> {
    let hash = hex::encode(code_hash);
    include_str!("../contracts/known.txt")
        .lines()
        .filter_map(|l| l.strip_prefix(&hash)?.trim().split_once(' '))
        .next()
}

/// For authors: everything that is wrong with a file's text, compared with the methods it has.
pub fn check(code: &[u8]) -> Vec<String> {
    let Some(text) = section(code) else {
        return vec!["the file says nothing about itself (contracts/ABOUT.md)".into()];
    };
    let about = match parse(text) {
        Ok(a) => a,
        Err(e) => return vec![e],
    };
    let mut wrong = vec![];
    let have = exports(code);
    for m in &about.methods {
        if !have.contains(&m.name) {
            wrong.push(format!("there is no method \"{}\"", m.name));
        }
    }
    for m in have.iter().filter(|m| about.method(m).is_none()) {
        wrong.push(format!("\"{m}\" is not described"));
    }
    wrong
}

/// As it stands in the text.
impl std::fmt::Display for Method {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let list = |v: &[Field]| -> String {
            let one = |f: &Field| {
                let times = match f.times {
                    Times::Once => "",
                    Times::Maybe => "?",
                    Times::Many => "*",
                };
                format!("{} {}{times}", f.name, f.kind.name())
            };
            v.iter().map(one).collect::<Vec<_>>().join(", ")
        };
        let how = if self.writes { "write" } else { "read" };
        write!(f, "{how} {}({})", self.name, list(&self.args))?;
        if self.coins {
            write!(f, " +coins")?;
        }
        if !self.returns.is_empty() {
            write!(f, " -> {}", list(&self.returns))?;
        }
        if !self.text.is_empty() {
            write!(f, ": {}", self.text)?;
        }
        Ok(())
    }
}

impl About {
    pub fn method(&self, name: &str) -> Option<&Method> {
        self.methods.iter().find(|m| m.name == name)
    }
    pub fn json(&self) -> serde_json::Value {
        let list = |f: &[Field]| -> Vec<serde_json::Value> {
            f.iter()
                .map(|f| {
                    let times = match f.times {
                        Times::Once => "once",
                        Times::Maybe => "maybe",
                        Times::Many => "many",
                    };
                    serde_json::json!({"name": f.name, "type": f.kind.name(), "times": times})
                })
                .collect()
        };
        serde_json::json!({
            "text": self.text,
            "methods": self.methods.iter().map(|m| serde_json::json!({
                "name": m.name,
                "writes": m.writes,
                "coins": m.coins,
                "args": list(&m.args),
                "returns": list(&m.returns),
                "text": m.text,
            })).collect::<Vec<_>>(),
        })
    }
}

/// Bytes as the fields say: name and value, as people read it. `None` if they do not fit.
pub fn read(fields: &[Field], mut b: &[u8]) -> Option<Vec<(String, String)>> {
    let mut out = vec![];
    for f in fields {
        let mut once = |b: &mut &[u8]| -> Option<()> {
            let (x, rest) = cut(b, f.kind.size().unwrap_or(b.len()))?;
            *b = rest;
            let value = match f.kind {
                Kind::U8 => x[0].to_string(),
                Kind::U64 | Kind::Coins | Kind::Block => {
                    u64::from_le_bytes(x.try_into().ok()?).to_string()
                }
                Kind::Text => {
                    let s = std::str::from_utf8(x).ok()?;
                    (!s.chars().any(hidden)).then(|| s.to_string())?
                }
                Kind::Address | Kind::Hash | Kind::Bytes => hex::encode(x),
            };
            out.push((f.name.clone(), value));
            Some(())
        };
        match f.times {
            Times::Once => once(&mut b)?,
            Times::Maybe if b.is_empty() => {}
            Times::Maybe => once(&mut b)?,
            Times::Many => {
                while !b.is_empty() {
                    once(&mut b)?
                }
            }
        }
    }
    b.is_empty().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wasm(sections: &[(u8, &[u8])]) -> Vec<u8> {
        let mut v = b"\0asm\x01\0\0\0".to_vec();
        for (id, body) in sections {
            v.push(*id);
            assert!(body.len() < 1 << 14);
            v.extend([(body.len() & 0x7f) as u8 | 0x80, (body.len() >> 7) as u8]);
            v.extend(*body);
        }
        v
    }
    fn about(text: &str) -> Vec<u8> {
        [
            &[SECTION.len() as u8][..],
            SECTION.as_bytes(),
            text.as_bytes(),
        ]
        .concat()
    }
    const TEXT: &str = "qchain-about 1\nA pool.\n  Second line.\n\n\
        read quote(side u64, amount u64) -> out u64: What it pays: now\n\
        read items_of(who address, first u64) -> count u64, ids u64*\n\
        write swap(side u64, least u64, until block) +coins -> out u64: Change\n\
        write set_owner(new address?)\nwrite mint(to address, link text)\n";

    #[test]
    fn reads_what_a_contract_says() {
        let a = parse(TEXT.as_bytes()).unwrap();
        assert_eq!(a.text, "A pool. Second line.");
        assert_eq!(a.methods.len(), 5);
        let q = a.method("quote").unwrap();
        assert_eq!(
            (q.writes, q.coins, q.text.as_str()),
            (false, false, "What it pays: now")
        );
        assert_eq!(
            (q.args[1].name.as_str(), q.args[1].kind),
            ("amount", Kind::U64)
        );
        let s = a.method("swap").unwrap();
        assert!(s.writes && s.coins && s.args[2].kind == Kind::Block);
        assert_eq!(a.method("items_of").unwrap().returns[1].times, Times::Many);
        assert_eq!(a.method("set_owner").unwrap().args[0].times, Times::Maybe);
        // written out again it reads the same
        let mut t = format!("{FIRST}\n{}\n", a.text);
        a.methods.iter().for_each(|m| t += &format!("{m}\n"));
        assert_eq!(parse(t.as_bytes()).unwrap(), a);
        assert_eq!(a.json()["methods"][4]["args"][1]["type"], "text");
    }

    #[test]
    fn says_what_is_wrong() {
        for (line, why) in [
            ("read x(", "a method needs ( )"),
            ("read X()", "is not a name"),
            ("read x(a)", "needs a name and a type"),
            ("read x(a u32)", "there is no type \"u32\""),
            ("read x(a text, b u64)", "can only be the last one"),
            ("read x(a u64*, b u64)", "can only be the last one"),
            ("read x(a bytes*)", "no ? or *"),
            ("read x(a u64, a u64)", "is there twice"),
            ("read x() +coins", "takes no coins"),
            ("write x() coins", "is not expected here"),
            ("write x()\nwrite x()", "line 3: \"x\" is there twice"),
            ("read x(): a\u{202e}b", "cannot be seen"),
            ("write x()\nhello", "begins with read or write"),
        ] {
            let e = parse(format!("{FIRST}\n{line}").as_bytes());
            let e = e.unwrap_err();
            assert!(e.contains(why), "{line}: {e}");
        }
        // before the first method it is a sentence about the contract
        let a = parse(format!("{FIRST}\nread x").as_bytes()).unwrap();
        assert_eq!((a.text.as_str(), a.methods.len()), ("read x", 0));
        assert!(parse(b"hello").unwrap_err().contains("first line"));
        assert!(parse(&[FIRST.as_bytes(), b"\n\xff"].concat()).is_err());
        assert!(parse(&vec![b'a'; MAX_TEXT + 1]).is_err());
        let many = |n| {
            format!("{FIRST}\n") + &(0..n).map(|i| format!("read m{i}()\n")).collect::<String>()
        };
        assert!(parse(many(MAX_METHODS).as_bytes()).is_ok());
        assert!(parse(many(MAX_METHODS + 1).as_bytes()).is_err());
    }

    #[test]
    fn finds_it_in_a_file_and_leaves_out_what_is_not_there() {
        // exports: the function `quote`, the memory `memory`, the function `init`
        let ex = [
            &[3u8, 5][..],
            b"quote",
            &[0, 0, 6],
            b"memory",
            &[2, 0, 4],
            b"init",
            &[0, 1],
        ]
        .concat();
        let code = wasm(&[(1, &[0]), (7, &ex), (0, &about(TEXT))]);
        assert_eq!(exports(&code), ["quote", "init"]);
        let a = of(&code).unwrap();
        assert_eq!(a.methods.len(), 1);
        let wrong = check(&code);
        assert_eq!(wrong.len(), 5, "{wrong:?}");
        assert_eq!(wrong[4], "\"init\" is not described");
        assert_eq!(
            check(&wasm(&[]))[0],
            "the file says nothing about itself (contracts/ABOUT.md)"
        );
        // another section of that kind, one cut short, and files that are no WebAssembly
        assert!(of(&wasm(&[(0, b"\x04namex")])).is_none());
        for n in 0..code.len() {
            let _ = (of(&code[..n]), check(&code[..n]));
        }
        // files changed at random: never a panic (xorshift, the same in every run)
        let mut x = 20261225u64;
        for _ in 0..100_000 {
            let mut c = code.clone();
            for _ in 0..3 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let at = (x >> 8) as usize % c.len();
                c[at] = x as u8;
            }
            if let Some(a) = of(&c) {
                a.json();
                a.methods.iter().for_each(|m| drop(read(&m.returns, &c)));
            }
            check(&c);
        }
        assert!(of(b"hello").is_none() && exports(b"").is_empty());
        assert!(section(&[&b"\0asm\x01\0\0\0\0"[..], &[0xff; 9]].concat()).is_none());
    }

    /// A new build of an example that is not in the list would be shown as an unknown contract.
    #[test]
    fn every_example_is_known() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/contracts/build");
        let mut n = 0;
        for f in std::fs::read_dir(dir).unwrap() {
            let path = f.unwrap().path();
            let hash = crate::crypto::sha3(&std::fs::read(&path).unwrap());
            let name = path.file_stem().unwrap().to_str().unwrap();
            let line = format!("add to contracts/known.txt: {} {name}", hex::encode(hash));
            assert_eq!(known(&hash).expect(&line).0, name);
            n += 1;
        }
        assert!(n >= 11);
        assert_eq!(known(&[7; 32]), None);
    }

    #[test]
    fn reads_bytes_as_the_fields_say() {
        let a = parse(TEXT.as_bytes()).unwrap();
        let ids = &a.method("items_of").unwrap().returns;
        let n = |v: &[u64]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let got = read(ids, &n(&[2, 7, 9])).unwrap();
        let got: Vec<_> = got.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(got, [("count", "2"), ("ids", "7"), ("ids", "9")]);
        assert_eq!(read(ids, &n(&[2])).unwrap().len(), 1);
        for bad in [&b""[..], b"1234567", &[0; 9], &[0; 17]] {
            assert_eq!(read(ids, bad), None);
        }
        let own = &a.method("set_owner").unwrap().args;
        assert!(read(own, b"").unwrap().is_empty());
        assert_eq!(read(own, &[1; 32]).unwrap()[0].1, "01".repeat(32));
        assert_eq!(read(own, &[1; 33]), None);
        let mint = &a.method("mint").unwrap().args;
        let with = |s: &str| [&[1u8; 32][..], s.as_bytes()].concat();
        assert_eq!(read(mint, &with("a b")).unwrap()[1].1, "a b");
        assert_eq!(read(mint, &with("")).unwrap()[1].1, "");
        assert_eq!(read(mint, &with("a\u{202e}")), None);
    }
}
