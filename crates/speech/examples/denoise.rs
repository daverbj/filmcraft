//! Clean a 48 kHz mono 16-bit WAV with DeepFilterNet 3:
//! `cargo run --release -p filmcraft-speech --features denoise --example denoise -- <models dir> <in.wav> <out.wav> [reduction dB]`

use std::io::{Read, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let [_, dir, input, output, rest @ ..] = args.as_slice() else {
        return Err("usage: denoise <models dir> <in.wav> <out.wav> [reduction dB]".into());
    };
    let reduction: f32 = rest.first().and_then(|r| r.parse().ok()).unwrap_or(100.0);
    let mut bytes = Vec::new();
    std::fs::File::open(input)?.read_to_end(&mut bytes)?;
    // a canonical PCM WAV: the samples follow the "data" chunk
    let data = bytes.windows(4).position(|w| w == b"data").ok_or("no data chunk")? + 8;
    let samples: Vec<f32> = bytes[data..].as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect();
    let t0 = std::time::Instant::now();
    let model = filmcraft_speech::denoise::Model::load(std::path::Path::new(dir))?;
    let t1 = std::time::Instant::now();
    let out = filmcraft_speech::denoise::denoise(&model, &samples, reduction, &mut |_, _| true)?;
    let secs = samples.len() as f64 / 48_000.0;
    eprintln!(
        "loaded in {:.2} s; {secs:.1} s of audio cleaned in {:.2} s (RTF {:.3})",
        (t1 - t0).as_secs_f64(),
        t1.elapsed().as_secs_f64(),
        t1.elapsed().as_secs_f64() / secs
    );
    let mut f = std::fs::File::create(output)?;
    let n = (out.len() * 2) as u32;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + n).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&48_000u32.to_le_bytes())?;
    f.write_all(&96_000u32.to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&n.to_le_bytes())?;
    for s in out {
        f.write_all(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())?;
    }
    Ok(())
}
