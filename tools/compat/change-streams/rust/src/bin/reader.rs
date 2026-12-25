// SPDX-License-Identifier: Apache-2.0
//! As reader.py, with the `oliviadb` crate.
use std::io::Write;
use std::time::Duration;

use oliviadb::native::{Native, TlsOptions};
use oliviadb::{Client, Since};

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

fn http() -> Client {
    let mut b = Client::builder([env("URL")]).api_key(&env("KEY"));
    if !env("CA").is_empty() {
        b = b.ca_file(env("CA")).expect("the CA file");
    }
    b.build().expect("a client")
}

fn native() -> Result<Native, oliviadb::Error> {
    if env("CA").is_empty() {
        return Native::connect_tcp(&env("NATIVE"), "token", &env("KEY"));
    }
    let tls = TlsOptions { ca_file: Some(env("CA").into()), ..Default::default() };
    Native::connect_tls(&env("NATIVE"), &tls, "token", &env("KEY"))
}

/// Takes the path of one change; true when COUNT have been read.
struct Seen(usize, usize);

impl Seen {
    fn take(&mut self, path: &str) -> bool {
        println!("c {path}");
        std::io::stdout().flush().ok();
        self.0 += 1;
        if self.0 == 10 {
            std::thread::sleep(Duration::from_millis(1500));
        }
        self.0 == self.1
    }
}

fn read(mode: &str, seen: &mut Seen) -> Result<(), oliviadb::Error> {
    match mode {
        "raw-http" => {
            for e in http().change_stream(&["Shelf"], &Since::Start) {
                let e = e?;
                if e.kind == "change" {
                    let v: serde_json::Value = serde_json::from_str(&e.data).expect("a JSON event");
                    if seen.take(v["path"].as_str().unwrap_or_default()) {
                        break;
                    }
                }
            }
        }
        "raw-native" => {
            let n = native()?;
            for c in n.changes(&["Shelf"], "start")? {
                if seen.take(c?.to_json()?["path"].as_str().unwrap_or_default()) {
                    break;
                }
            }
        }
        #[cfg(feature = "typed")]
        _ => typed::read(mode, seen)?,
        #[cfg(not(feature = "typed"))]
        _ => panic!("built without typed"),
    }
    Ok(())
}

#[cfg(feature = "typed")]
mod typed {
    use super::*;
    use oliviadb::dsl::{AnyModel, CanWatch, Conn, Path, Raw};
    use oliviadb::v2::db::Db;

    struct Node;

    impl AnyModel for Node {
        fn from_any(_: &Raw) -> Result<Self, oliviadb::Error> {
            Ok(Node)
        }
    }

    struct Shelves;

    impl CanWatch for Shelves {
        type Change = Node;
        fn watch_path(&self) -> Path {
            Path::root("Shelf")
        }
    }

    pub fn read(mode: &str, seen: &mut Seen) -> Result<(), oliviadb::Error> {
        let conn = if mode == "typed-http" { Conn::from(http()) } else { Conn::from(native()?) };
        let db = Db::new(conn);
        let watch = db.changes(Shelves);
        for c in watch.from("start").buffer(4).poll(Duration::from_millis(50)).stream()? {
            if seen.take(&c?.path) {
                break;
            }
        }
        Ok(())
    }
}

fn main() {
    let count: usize = env("COUNT").parse().expect("COUNT");
    let mut seen = Seen(0, count);
    match read(&env("MODE"), &mut seen) {
        Ok(()) if seen.0 == count => println!("ok"),
        Ok(()) => println!("ended after {}", seen.0),
        Err(e) => println!("refused: {}", e.to_string().replace('\n', " ")),
    }
}
