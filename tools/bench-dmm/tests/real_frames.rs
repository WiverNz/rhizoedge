//! Frames recorded from the real meter decode to what its display showed.
#![allow(clippy::unwrap_used, missing_docs)]

use bench_dmm::p4390::decode;

#[test]
fn recorded_frames_match_the_display() {
    let text = include_str!("frames.txt");
    let mut n = 0;
    for line in text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
    {
        let f: Vec<&str> = line.split('|').map(str::trim).collect();
        let bytes: Vec<u8> = f[0]
            .split_whitespace()
            .map(|x| u8::from_str_radix(x, 16).unwrap())
            .collect();
        let r = decode(&bytes).unwrap_or_else(|e| panic!("{line}: {e}"));
        let function = serde_json::to_value(r.function).unwrap();
        assert_eq!(
            (
                function.as_str().unwrap(),
                r.display.as_str(),
                r.unit.as_str()
            ),
            (f[1], f[2], f[3]),
            "{line}"
        );
        n += 1;
    }
    assert!(n >= 1);
}
