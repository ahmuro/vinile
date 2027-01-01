//! `bench db <library.db> [rounds]`: how long reading the library takes. `bench crypto`: how
//! fast this processor encrypts, as the sync will have to. Work on a copy: opening migrates.
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("db") => {
            for t in vinile_mobile::library::timings(a[1].clone(), a.get(2).map_or(9, |r| r.parse().unwrap()))? {
                println!("{:9.2} ms  {}", t.ms, t.what);
            }
        }
        Some("crypto") => {
            use ring::aead::*;
            for (name, alg) in [("AES-256-GCM", &AES_256_GCM), ("ChaCha20-Poly1305", &CHACHA20_POLY1305)] {
                let key = LessSafeKey::new(UnboundKey::new(alg, &[7; 32]).unwrap());
                let mut buf = vec![1u8; 16 * 1024];
                let t = std::time::Instant::now();
                let mut n = 0u64;
                while t.elapsed().as_secs_f64() < 1.0 {
                    n += 1;
                    let mut nonce = [0; 12];
                    nonce[..8].copy_from_slice(&n.to_le_bytes());
                    let _ = key.seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut buf).unwrap();
                }
                println!("{name}: {:.0} MB/s", n as f64 * buf.len() as f64 / 1e6 / t.elapsed().as_secs_f64());
            }
        }
        _ => eprintln!("bench db <library.db> [rounds] | bench crypto"),
    }
    Ok(())
}
