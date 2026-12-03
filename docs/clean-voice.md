# Clean Voice

**Clip ▸ Audio Options ▸ Clean Voice (AI)** (command `audio.cleanVoice`) removes background noise from
speech on this computer: fans and air conditioning, hum and hiss, traffic, wind, room noise. Nothing is
uploaded and it costs nothing.

- **What it takes:** the selected audio clips, or video clips through their linked audio. Clips cut from
  the same recording are cleaned together, once.
- **How:** in the background, the part of each recording the clips use is decoded at 48 kHz mono and run
  through DeepFilterNet 3, a small speech-enhancement network (`crates/speech/src/denoise.rs`, run with
  `tract` on the CPU; about 20× faster than real time in a release build). The cleaned audio is written
  as a WAV that lines up with the recording, imported into the **Cleaned Voice** bin, and put in place of
  the clips' sound. Each clip keeps its place in the media and on the timeline. One undo puts the
  original back.
- **Amount** (`amount`, 0-100, default 100): how far the noise is lowered. 50-70 keeps a little room
  sound, which can sound more natural.
- **Other voices stay:** crowd chatter, commentary and other people talking are speech to the model.
  To keep one voice and drop the others, use Retouch Studio's sound separation.
- **The model** (8 MB, MIT OR Apache-2.0, pinned and SHA-256 checked) is downloaded once into
  `<data dir>/models/deepfilternet3/`, only after the user allows it in a dialog that shows its size,
  source and licence. A request from Retouch Studio's agent waits for the same answer
  (`audio.cleanVoiceAnswer {"allow": true}`).
- **Build:** the `voice-clean` feature (on by default in the desktop app).

The end-to-end test downloads the model:
`cargo test -p filmcraft-engine --features voice-clean -- --ignored clean_voice`.
