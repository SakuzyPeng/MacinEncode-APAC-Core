//! Convert pinned, independently documented data files to static arrays.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::{env, fs, path::PathBuf};

fn read(name: &str, digest: &str) -> Value {
    let path = format!("data/{name}.json");
    println!("cargo:rerun-if-changed={path}");
    let bytes = fs::read(&path).unwrap();
    assert_eq!(
        Sha256::digest(&bytes)
            .iter()
            .fold(String::with_capacity(64), |mut hex, b| {
                write!(hex, "{b:02x}").unwrap();
                hex
            }),
        digest,
        "unexpected {path}"
    );
    serde_json::from_slice(&bytes).unwrap()
}

fn book(out: &mut String, item: &Value) {
    let codes = item["codes"].as_array().unwrap();
    let bits = item["bits"].as_array().unwrap();
    assert_eq!(codes.len(), bits.len());
    out.push_str("&[");
    for (code, n) in codes.iter().zip(bits) {
        write!(out, "({code},{n}),").unwrap();
    }
    out.push(']');
}

fn floats(out: &mut String, name: &str, item: &Value) {
    let words = item.as_array().unwrap();
    let pairs = words[0].is_array();
    let typ = if pairs { "[f64;2]" } else { "f64" };
    write!(out, "pub static {name}:[{typ};{}]=[", words.len()).unwrap();
    for entry in words {
        if let Some(pair) = entry.as_array() {
            write!(
                out,
                "[f64::from_bits({}),f64::from_bits({})],",
                pair[0], pair[1]
            )
            .unwrap();
        } else {
            write!(out, "f64::from_bits({entry}),").unwrap();
        }
    }
    out.push_str("];\n");
}

fn cac() {
    let books = read(
        "cac-codebooks-measured-v1",
        "87f8b01726741470ed7eddfeacf92fc86d7297dbe5604cfcac4a9cdf994786e6",
    );
    let math = read(
        "cac-math-v1",
        "bdc1fe98c21a59f1fb93f949539bd0863f64863c09db7da9ed625984199e0a47",
    );
    let mut out = String::new();
    for (name, key, len) in [("GAINS", "gain", 35), ("REPEATS", "repeat", 44)] {
        assert_eq!(books[key]["codes"].as_array().unwrap().len(), len);
        write!(out, "const {name}: &[(u32,u8)] = ").unwrap();
        book(&mut out, &books[key]);
        out.push_str(";\n");
    }
    out.push_str("const ROTATIONS:[Rotation;35]=[\n");
    for r in math["rotations"].as_array().unwrap() {
        writeln!(
            out,
            "Rotation{{a:f64::from_bits({}), b:f64::from_bits({}), swap:{}}},",
            r["a_f64"], r["b_f64"], r["swap"]
        )
        .unwrap();
    }
    out.push_str("];\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("cac.rs"),
        out,
    )
    .unwrap();
}

fn tns(cb: &Value) {
    let tables = read(
        "aac-sfb-tns-v1",
        "3eae5c6d757f04b5d5a46e8b8338d8778dae486729053764913d348fd05de3db",
    );
    let math = read(
        "tns-math-v1",
        "4ab670dfd9cc8ad666884ce14e0ebeeb6f870e01fecb344aa415f4c7acc740e1",
    );
    let mut out = String::new();
    for rate in [44100, 48000] {
        let row = tables["rates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["sample_rate"] == rate)
            .unwrap();
        for key in ["long_offsets", "short_offsets"] {
            assert_eq!(row[key], cb[key]);
        }
        assert_eq!(row["tns_short_limit"], 14);
        writeln!(out, "const LONG_{rate}:usize={};", row["tns_long_limit"]).unwrap();
    }
    floats(&mut out, "REFLECTION", &math["reflection_f64"]["4"]);
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("tns.rs"),
        out,
    )
    .unwrap();
}

fn main() {
    cac();
    let cb = read(
        "sq-codebooks",
        "8933068fd40ff12501f0ac9c927570cc5d3dc032d4d13560380d5d5bbf3eb205",
    );
    tns(&cb);
    let math = read(
        "sq-math-v2",
        "5d482a7db927c0641aeb53a84c557af6615c4dbbe91bf135142d82c62d8e435f",
    );
    let mut out = String::new();
    for (name, key) in [("LONG", "long_offsets"), ("SHORT", "short_offsets")] {
        writeln!(out, "pub static {name}:&[usize]=&{};", cb[key]).unwrap();
    }
    out.push_str("pub type Book = &'static [(u32,u8)];\npub static SCALE:Book=");
    book(&mut out, &cb["scalefactor"]);
    out.push_str(";\npub static SPECTRUM:[Book;12]=[&[],");
    for item in cb["spectral"].as_array().unwrap() {
        book(&mut out, item);
        out.push(',');
    }
    out.push_str("];\n");
    floats(&mut out, "MAG", &math["inverse_quantizer_f64"]);
    floats(&mut out, "GAIN", &math["gains_f64"]);
    for n in ["128", "1024"] {
        let t = &math["transforms"][n];
        for (name, key) in [
            ("SINE", "window_f64"),
            ("MOD", "modulation_f64"),
            ("TWIDDLE", "twiddles_f64"),
        ] {
            floats(&mut out, &format!("{name}_{n}"), &t[key]);
        }
    }
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("tables.rs"),
        out,
    )
    .unwrap();
}
