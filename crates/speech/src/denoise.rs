//! Speech noise reduction with DeepFilterNet 3 (feature `denoise`).
//!
//! A neural network that keeps speech and removes the rest of a recording's noise (fans, traffic,
//! hum, rooms, wind, crowd murmur). It works on 48 kHz mono audio in 10 ms hops: a short-time
//! Fourier transform (960-point Vorbis window, 480-sample hop), ERB-band and complex features with
//! running normalisation, three ONNX networks run frame by frame with `tract` (an encoder, an
//! ERB-gain decoder and a deep-filtering decoder), the gains and the deep filter applied to the
//! spectrum, and overlap-add synthesis. The output lines up with the input (the 30 ms of STFT and
//! look-ahead delay is removed).
//!
//! Ported from DeepFilterNet's `libDF` (`lib.rs`, `tract.rs`), © Hendrik Schröter, MIT OR
//! Apache-2.0, <https://github.com/Rikorose/DeepFilterNet> at commit
//! 7b14b895fe7fc42cab72b4a4c1e49c982bd6404b; changed: mono only, no `unsafe` (buffers are copied),
//! no post-filter, the model settings fixed to DeepFilterNet 3's. The model weights are not bundled:
//! [`MODEL`] is downloaded on first use (same licence).

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use tract_onnx::prelude::*;
use tract_onnx::tract_hir::shapefactoid;
use tract_pulse::internal::ToDim;
use tract_pulse::model::{PulsedModel, PulsedModelExt};

use crate::SpeechError;
use crate::models::ModelFile;

/// The sample rate the model works at.
pub const SAMPLE_RATE: u32 = 48_000;

/// DeepFilterNet 3 (ONNX export), pinned to a revision of its repository.
pub const MODEL: ModelFile = ModelFile {
    name: "DeepFilterNet3_onnx.tar.gz",
    url: "https://raw.githubusercontent.com/Rikorose/DeepFilterNet/7b14b895fe7fc42cab72b4a4c1e49c982bd6404b/models/DeepFilterNet3_onnx.tar.gz",
    sha256: "c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616",
    size: 7_983_136,
};
pub const MODEL_LICENSE: &str = "MIT OR Apache-2.0";
pub const MODEL_SOURCE: &str = "https://github.com/Rikorose/DeepFilterNet";
/// Where the model lives under the speech models directory.
pub const MODEL_DIR: &str = "deepfilternet3";

// DeepFilterNet 3's settings (its config.ini)
const FFT: usize = 960;
const HOP: usize = 480;
const FREQS: usize = FFT / 2 + 1;
const NB_ERB: usize = 32;
const NB_DF: usize = 96;
const MIN_ERB_FREQS: usize = 2;
const DF_ORDER: usize = 5;
const CONV_LOOKAHEAD: usize = 2;
const LOOKAHEAD: usize = 2;
const CONV_CH: usize = 64;
const NORM_TAU: f32 = 1.0;
// the decoders' input sizes
const HIDDEN: usize = CONV_CH * NB_ERB / 4;
const ERB_QUARTER: usize = NB_ERB / 4;
const ERB_HALF: usize = NB_ERB / 2;
// the stages by local SNR (dB)
const MIN_DB: f32 = -10.0;
const MAX_DB_ERB: f32 = 30.0;
const MAX_DB_DF: f32 = 20.0;
const MEAN_NORM_INIT: [f32; 2] = [-60.0, -90.0];
const UNIT_NORM_INIT: [f32; 2] = [0.001, 0.0001];

type Runnable = Arc<TypedSimplePlan<TypedModel>>;
type Plan = TypedSimpleState<TypedModel, Runnable>;

fn err(e: impl std::fmt::Display) -> SpeechError {
    SpeechError::Model(e.to_string())
}

/// The three networks, ready to run (load once; each [`Denoiser`] clones the plans).
#[derive(Clone)]
pub struct Model {
    enc: Runnable,
    erb_dec: Runnable,
    df_dec: Runnable,
}

impl Model {
    /// Whether the model file is downloaded and intact (size checked; the download verified its
    /// SHA-256).
    pub fn installed(models_dir: &Path) -> bool {
        std::fs::metadata(models_dir.join(MODEL_DIR).join(MODEL.name)).is_ok_and(|m| m.len() == MODEL.size)
    }

    /// Load the model from the speech models directory.
    pub fn load(models_dir: &Path) -> Result<Model, SpeechError> {
        let path = models_dir.join(MODEL_DIR).join(MODEL.name);
        let file = std::fs::File::open(&path).map_err(|e| SpeechError::Model(format!("{}: {e}", path.display())))?;
        Self::from_targz(file)
    }

    fn from_targz(r: impl Read) -> Result<Model, SpeechError> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(r));
        let (mut enc, mut erb_dec, mut df_dec) = (Vec::new(), Vec::new(), Vec::new());
        for entry in archive.entries().map_err(err)? {
            let mut f = entry.map_err(err)?;
            let path = f.path().map_err(err)?.into_owned();
            let target = if path.ends_with("enc.onnx") {
                &mut enc
            } else if path.ends_with("erb_dec.onnx") {
                &mut erb_dec
            } else if path.ends_with("df_dec.onnx") {
                &mut df_dec
            } else {
                continue;
            };
            f.read_to_end(target).map_err(err)?;
        }
        if enc.is_empty() || erb_dec.is_empty() || df_dec.is_empty() {
            return Err(SpeechError::Model("the DeepFilterNet archive lacks a network".into()));
        }
        Ok(Model { enc: encoder(&enc)?, erb_dec: erb_decoder(&erb_dec)?, df_dec: df_decoder(&df_dec)? })
    }
}

fn onnx(bytes: &[u8]) -> Result<InferenceModel, SpeechError> {
    tract_onnx::onnx().with_ignore_output_shapes(true).model_for_read(&mut std::io::Cursor::new(bytes)).map_err(err)
}

/// A model with a streaming time axis `S`, turned into one that takes one frame at a time.
fn pulsed(m: InferenceModel, s: &Symbol) -> Result<Runnable, SpeechError> {
    let mut m = m;
    m.analyse(true).map_err(err)?;
    let mut typed = m.into_typed().map_err(err)?;
    typed.declutter().map_err(err)?;
    let p = PulsedModel::new(&typed, s.clone(), &1.to_dim()).map_err(err)?;
    Ok(Arc::new(p.into_typed().map_err(err)?.into_optimized().map_err(err)?.into_runnable().map_err(err)?))
}

/// An f32 input of the given shape (`s` is the streaming time axis).
macro_rules! fact {
    ($($d:tt),+) => {
        InferenceFact::dt_shape(f32::datum_type(), shapefactoid!($($d),+))
    };
}

fn encoder(bytes: &[u8]) -> Result<Runnable, SpeechError> {
    let m = onnx(bytes)?;
    let s = m.symbols.sym("S");
    let m = m
        .with_input_fact(0, fact!(1, 1, s, NB_ERB))
        .and_then(|m| m.with_input_fact(1, fact!(1, 2, s, NB_DF)))
        .and_then(|m| m.with_input_names(["feat_erb", "feat_spec"]))
        .and_then(|m| m.with_output_names(["e0", "e1", "e2", "e3", "emb", "c0", "lsnr"]))
        .map_err(err)?;
    pulsed(m, &s)
}

fn erb_decoder(bytes: &[u8]) -> Result<Runnable, SpeechError> {
    let m = onnx(bytes)?;
    let s = m.symbols.sym("S");
    let m = m
        .with_input_fact(0, fact!(1, s, HIDDEN))
        .and_then(|m| m.with_input_fact(1, fact!(1, CONV_CH, s, ERB_QUARTER)))
        .and_then(|m| m.with_input_fact(2, fact!(1, CONV_CH, s, ERB_QUARTER)))
        .and_then(|m| m.with_input_fact(3, fact!(1, CONV_CH, s, ERB_HALF)))
        .and_then(|m| m.with_input_fact(4, fact!(1, CONV_CH, s, NB_ERB)))
        .and_then(|m| m.with_input_names(["emb", "e3", "e2", "e1", "e0"]))
        .and_then(|m| m.with_output_names(["m"]))
        .map_err(err)?;
    pulsed(m, &s)
}

fn df_decoder(bytes: &[u8]) -> Result<Runnable, SpeechError> {
    let m = onnx(bytes)?;
    let s = m.symbols.sym("S");
    let m = m
        .with_input_fact(0, fact!(1, s, HIDDEN))
        .and_then(|m| m.with_input_fact(1, fact!(1, CONV_CH, s, NB_DF)))
        .and_then(|m| m.with_input_names(["emb", "c0"]))
        .and_then(|m| m.with_output_names(["coefs"]))
        .map_err(err)?;
    pulsed(m, &s)
}

// ---------------------------------------------------------------------------------------------
// Signal processing (STFT, ERB bands, normalisation)

fn freq2erb(hz: f32) -> f32 {
    9.265 * (hz / (24.7 * 9.265)).ln_1p()
}

fn erb2freq(erb: f32) -> f32 {
    24.7 * 9.265 * ((erb / 9.265).exp() - 1.0)
}

/// How many FFT bins each ERB band spans (they sum to the bin count).
fn erb_bands(sr: usize, fft: usize, bands: usize, min_bins: usize) -> Vec<usize> {
    let width = sr as f32 / fft as f32;
    let (low, high) = (freq2erb(0.0), freq2erb((sr / 2) as f32));
    let step = (high - low) / bands as f32;
    let mut out = vec![0usize; bands];
    let (mut prev, mut over) = (0i64, 0i64);
    for (i, o) in out.iter_mut().enumerate() {
        let fb = (erb2freq(low + (i + 1) as f32 * step) / width).round() as i64;
        let mut n = fb - prev - over;
        if n < min_bins as i64 {
            over = min_bins as i64 - n;
            n = min_bins as i64;
        } else {
            over = 0;
        }
        *o = n.max(0) as usize;
        prev = fb;
    }
    if let Some(last) = out.last_mut() {
        *last += 1;
    }
    let total: usize = out.iter().sum();
    let bins = fft / 2 + 1;
    if total > bins
        && let Some(last) = out.last_mut()
    {
        *last = last.saturating_sub(total - bins);
    }
    out
}

fn norm_alpha(sr: usize, hop: usize, tau: f32) -> f32 {
    let alpha = (-(hop as f32 / sr as f32) / tau).exp();
    let mut precision = 3;
    loop {
        let p = 10f32.powi(precision);
        let a = (alpha * p).round() / p;
        if a < 1.0 {
            return a;
        }
        precision += 1;
    }
}

struct Stft {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    wnorm: f32,
    erb: Vec<usize>,
    analysis_mem: Vec<f32>,
    synthesis_mem: Vec<f32>,
    mean_norm: Vec<f32>,
    unit_norm: Vec<f32>,
    alpha: f32,
}

impl Stft {
    fn new() -> Stft {
        let mut planner = RealFftPlanner::<f32>::new();
        let half = FFT / 2;
        let window = (0..FFT)
            .map(|i| {
                let s = (0.5 * std::f64::consts::PI * (i as f64 + 0.5) / half as f64).sin();
                (0.5 * std::f64::consts::PI * s * s).sin() as f32
            })
            .collect();
        let step_m = (MEAN_NORM_INIT[1] - MEAN_NORM_INIT[0]) / (NB_ERB - 1) as f32;
        let step_u = (UNIT_NORM_INIT[1] - UNIT_NORM_INIT[0]) / (NB_DF - 1) as f32;
        Stft {
            forward: planner.plan_fft_forward(FFT),
            inverse: planner.plan_fft_inverse(FFT),
            window,
            wnorm: 1.0 / (FFT.pow(2) as f32 / (2 * HOP) as f32),
            erb: erb_bands(SAMPLE_RATE as usize, FFT, NB_ERB, MIN_ERB_FREQS),
            analysis_mem: vec![0.0; FFT - HOP],
            synthesis_mem: vec![0.0; FFT - HOP],
            mean_norm: (0..NB_ERB).map(|i| MEAN_NORM_INIT[0] + i as f32 * step_m).collect(),
            unit_norm: (0..NB_DF).map(|i| UNIT_NORM_INIT[0] + i as f32 * step_u).collect(),
            alpha: norm_alpha(SAMPLE_RATE as usize, HOP, NORM_TAU),
        }
    }

    /// One hop of input → its spectrum (FREQS bins).
    fn analysis(&mut self, input: &[f32]) -> Result<Vec<Complex32>, SpeechError> {
        let mut buf = self.forward.make_input_vec();
        let split = FFT - HOP;
        for (i, b) in buf.iter_mut().enumerate() {
            let x = if i < split { self.analysis_mem[i] } else { input.get(i - split).copied().unwrap_or(0.0) };
            *b = x * self.window[i];
        }
        // the newest hop becomes the start of the next frame
        let keep = self.analysis_mem.len() - HOP;
        self.analysis_mem.rotate_left(HOP);
        for (m, &x) in self.analysis_mem[keep..].iter_mut().zip(input) {
            *m = x;
        }
        let mut out = self.forward.make_output_vec();
        self.forward.process(&mut buf, &mut out).map_err(err)?;
        for x in &mut out {
            *x *= self.wnorm;
        }
        Ok(out)
    }

    /// A spectrum → one hop of output (overlap-add).
    fn synthesis(&mut self, spec: &[Complex32], out: &mut [f32]) {
        let mut input = spec.to_vec();
        // the inverse transform wants real DC and Nyquist bins
        if let Some(first) = input.first_mut() {
            first.im = 0.0;
        }
        if let Some(last) = input.last_mut() {
            last.im = 0.0;
        }
        let mut x = self.inverse.make_output_vec();
        if self.inverse.process(&mut input, &mut x).is_err() {
            x.fill(0.0);
        }
        for (v, w) in x.iter_mut().zip(&self.window) {
            *v *= w;
        }
        for (o, (&xi, &mem)) in out.iter_mut().zip(x[..HOP].iter().zip(&self.synthesis_mem)) {
            *o = xi + mem;
        }
        let split = self.synthesis_mem.len() - HOP;
        self.synthesis_mem.rotate_left(HOP);
        for (i, m) in self.synthesis_mem.iter_mut().enumerate() {
            let xi = x[HOP + i];
            if i < split {
                *m += xi;
            } else {
                *m = xi;
            }
        }
    }

    /// ERB band energies in dB, mean-normalised (the encoder's first input).
    fn feat_erb(&mut self, spec: &[Complex32]) -> Vec<f32> {
        let mut out = vec![0.0f32; NB_ERB];
        let mut at = 0;
        for (o, &n) in out.iter_mut().zip(&self.erb) {
            let k = 1.0 / n.max(1) as f32;
            *o = spec[at..at + n].iter().map(|c| c.norm_sqr() * k).sum();
            at += n;
        }
        for (x, s) in out.iter_mut().zip(self.mean_norm.iter_mut()) {
            let db = (*x + 1e-10).log10() * 10.0;
            *s = db * (1.0 - self.alpha) + *s * self.alpha;
            *x = (db - *s) / 40.0;
        }
        out
    }

    /// The low bins unit-normalised, real parts then imaginary parts (the encoder's second input,
    /// shape [1, 2, 1, NB_DF]).
    fn feat_cplx(&mut self, spec: &[Complex32]) -> Vec<f32> {
        let mut out = vec![0.0f32; 2 * NB_DF];
        for (f, (x, s)) in spec[..NB_DF].iter().zip(self.unit_norm.iter_mut()).enumerate() {
            *s = x.norm() * (1.0 - self.alpha) + *s * self.alpha;
            let d = s.sqrt().max(1e-12);
            out[f] = x.re / d;
            out[NB_DF + f] = x.im / d;
        }
        out
    }

    fn apply_gains(&self, spec: &mut [Complex32], gains: &[f32]) {
        let mut at = 0;
        for (&n, &g) in self.erb.iter().zip(gains) {
            for x in &mut spec[at..at + n] {
                *x *= g;
            }
            at += n;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The streaming denoiser

/// One stream of 48 kHz mono audio being cleaned, a hop (10 ms) at a time.
pub struct Denoiser {
    enc: Plan,
    erb_dec: Plan,
    df_dec: Plan,
    stft: Stft,
    /// enhanced spectra; the one being finished is DF_ORDER - 1 back
    ys: VecDeque<Vec<Complex32>>,
    /// noisy spectra for the deep filter
    xs: VecDeque<Vec<Complex32>>,
    /// mix of the noisy signal kept (None: full reduction)
    limit: Option<f32>,
    quiet_hops: usize,
}

impl Denoiser {
    /// `reduction_db`: the most the noise is lowered (100 or more: no limit; 12-20 keeps some room).
    pub fn new(model: &Model, reduction_db: f32) -> Result<Denoiser, SpeechError> {
        let plan = |p: &Runnable| SimpleState::new(p.clone()).map_err(err);
        let lim = reduction_db.abs();
        let limit = if lim >= 100.0 { None } else { Some(10f32.powf(-lim.max(0.01) / 20.0)) };
        Ok(Denoiser {
            enc: plan(&model.enc)?,
            erb_dec: plan(&model.erb_dec)?,
            df_dec: plan(&model.df_dec)?,
            stft: Stft::new(),
            ys: (0..DF_ORDER + CONV_LOOKAHEAD).map(|_| vec![Complex32::default(); FREQS]).collect(),
            xs: (0..DF_ORDER.max(LOOKAHEAD)).map(|_| vec![Complex32::default(); FREQS]).collect(),
            limit,
            quiet_hops: 0,
        })
    }

    /// The delay (samples) between a sample going in and its cleaned self coming out.
    pub const DELAY: usize = (FFT - HOP) + LOOKAHEAD * HOP;
    pub const HOP: usize = HOP;

    /// Clean one hop (`HOP` samples) into `out`.
    pub fn process(&mut self, input: &[f32], out: &mut [f32]) -> Result<(), SpeechError> {
        let energy = input.iter().map(|x| x * x).sum::<f32>() / input.len().max(1) as f32;
        self.quiet_hops = if energy < 1e-7 { self.quiet_hops + 1 } else { 0 };
        let spec = self.stft.analysis(input)?;
        self.ys.pop_front();
        self.xs.pop_front();
        self.ys.push_back(spec.clone());
        self.xs.push_back(spec.clone());
        if self.quiet_hops > 5 {
            out.fill(0.0);
            return Ok(());
        }

        // the networks on the newest frame
        let erb = self.stft.feat_erb(&spec);
        let cplx = self.stft.feat_cplx(&spec);
        let erb_in = Tensor::from_shape(&[1, 1, 1, NB_ERB], &erb).map_err(err)?;
        let cplx_in = Tensor::from_shape(&[1, 2, 1, NB_DF], &cplx).map_err(err)?;
        let mut enc = self.enc.run(tvec!(erb_in.into(), cplx_in.into())).map_err(err)?;
        let lsnr = enc.pop().map(|t| t.as_slice::<f32>().ok().and_then(|s| s.first().copied()).unwrap_or(0.0)).unwrap_or(0.0);
        let c0 = enc.pop().ok_or_else(|| err("encoder output c0"))?;
        let emb = enc.pop().ok_or_else(|| err("encoder output emb"))?;
        let (gains_on, zero, df_on) = if lsnr < MIN_DB {
            (false, true, false)
        } else if lsnr > MAX_DB_ERB {
            (false, false, false)
        } else if lsnr > MAX_DB_DF {
            (true, false, false)
        } else {
            (true, false, true)
        };

        let gains: Option<Vec<f32>> = if gains_on {
            let (e3, e2, e1, e0) = (enc.pop(), enc.pop(), enc.pop(), enc.pop());
            let (Some(e3), Some(e2), Some(e1), Some(e0)) = (e3, e2, e1, e0) else {
                return Err(err("encoder outputs"));
            };
            let m = self.erb_dec.run(tvec!(emb.clone(), e3, e2, e1, e0)).map_err(err)?;
            let m = m.first().ok_or_else(|| err("ERB decoder output"))?;
            Some(m.as_slice::<f32>().map_err(err)?.to_vec())
        } else if zero {
            Some(vec![0.0; NB_ERB])
        } else {
            None
        };
        let target = DF_ORDER - 1;
        if let (Some(g), Some(y)) = (&gains, self.ys.get_mut(target)) {
            let mut frame = std::mem::take(y);
            self.stft.apply_gains(&mut frame, g);
            if let Some(y) = self.ys.get_mut(target) {
                *y = frame;
            }
        }
        let mut enhanced = self.ys.get(target).cloned().unwrap_or_else(|| vec![Complex32::default(); FREQS]);

        // deep filtering of the low bins from the noisy frames around this one
        if df_on {
            let coefs = self.df_dec.run(tvec!(emb, c0)).map_err(err)?;
            let coefs = coefs.first().ok_or_else(|| err("DF decoder output"))?;
            let c = coefs.as_slice::<f32>().map_err(err)?;
            if c.len() >= NB_DF * DF_ORDER * 2 {
                for e in &mut enhanced[..NB_DF] {
                    *e = Complex32::default();
                }
                for (k, x) in self.xs.iter().take(DF_ORDER).enumerate() {
                    for f in 0..NB_DF {
                        let i = (f * DF_ORDER + k) * 2;
                        enhanced[f] += x[f] * Complex32::new(c[i], c[i + 1]);
                    }
                }
            }
        }

        // keep some of the noisy signal when the reduction is limited
        if let Some(lim) = self.limit {
            let noisy_at = DF_ORDER.max(LOOKAHEAD) - LOOKAHEAD - 1;
            if let Some(noisy) = self.xs.get(noisy_at) {
                for (e, n) in enhanced.iter_mut().zip(noisy) {
                    *e = *e * (1.0 - lim) + *n * lim;
                }
            }
        }
        self.stft.synthesis(&enhanced, out);
        Ok(())
    }
}

/// Clean a whole 48 kHz mono recording. `progress(done, total)` returns false to stop. The output
/// has the input's length and lines up with it.
pub fn denoise(model: &Model, input: &[f32], reduction_db: f32, progress: &mut dyn FnMut(usize, usize) -> bool) -> Result<Vec<f32>, SpeechError> {
    let mut d = Denoiser::new(model, reduction_db)?;
    let delay = Denoiser::DELAY;
    let hops = (input.len() + delay).div_ceil(HOP);
    let mut out = vec![0.0f32; hops * HOP];
    let mut frame = vec![0.0f32; HOP];
    for h in 0..hops {
        let a = h * HOP;
        for (i, f) in frame.iter_mut().enumerate() {
            *f = input.get(a + i).copied().unwrap_or(0.0);
        }
        d.process(&frame, &mut out[a..a + HOP])?;
        if h % 50 == 0 && !progress(h, hops) {
            return Err(SpeechError::Cancelled);
        }
    }
    Ok(out.into_iter().skip(delay).take(input.len()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_erb_bands_cover_every_bin() {
        let bands = erb_bands(48_000, FFT, NB_ERB, MIN_ERB_FREQS);
        assert_eq!(bands.len(), NB_ERB);
        assert_eq!(bands.iter().sum::<usize>(), FREQS);
        assert!(bands.iter().all(|&n| n >= MIN_ERB_FREQS));
    }

    #[test]
    fn analysis_then_synthesis_gives_the_signal_back_after_the_stft_delay() {
        let mut s = Stft::new();
        let n = HOP * 40;
        let x: Vec<f32> = (0..n).map(|i| (i as f32 * 0.031).sin() * 0.5).collect();
        let mut y = vec![0.0f32; n];
        for h in 0..n / HOP {
            // the analysis normalisation and the two windows make a unit round trip
            let spec = s.analysis(&x[h * HOP..(h + 1) * HOP]).unwrap();
            s.synthesis(&spec, &mut y[h * HOP..(h + 1) * HOP]);
        }
        let d = FFT - HOP;
        let err: f32 = (d..n).map(|i| (y[i] - x[i - d]).abs()).fold(0.0, f32::max);
        let peak: f32 = x.iter().fold(0.0, |m, v| m.max(v.abs()));
        assert!(err < peak * 0.05, "round trip off by {err}");
    }

    #[test]
    fn the_norm_alpha_rounds_below_one() {
        let a = norm_alpha(48_000, HOP, NORM_TAU);
        assert!(a < 1.0 && a > 0.98, "{a}");
    }
}
