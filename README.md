<p align="center">
  <img src="assets/app-icon/filmcraft-1024.png" width="128" height="128" alt="ZorgDramaStudio icon: a teal Z with the Zorg mascot's visor and antennae on a dark tile, with film-strip perforations">
</p>

<h1 align="center">ZorgDramaStudio</h1>

<p align="center">
  <b>ZorgSocial's open-source video editor: professional editing, colour and sound, with AI generation built in.</b>
</p>

<p align="center">
  Native on macOS, Windows and Linux. Written in pure Rust.<br>
  Based on <a href="https://github.com/storytold/filmcraft">FilmCraft</a> by the ArtCraft team and the FilmCraft contributors.
</p>

<p align="center">
  <a href="#license-and-credits"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%7C%20Apache--2.0-2DD4BF?style=flat-square"></a>
  <img alt="Written in pure Rust" src="https://img.shields.io/badge/pure-Rust-8B5CF6?style=flat-square&logo=rust&logoColor=white">
  <img alt="Runs on macOS, Windows and Linux" src="https://img.shields.io/badge/runs%20on-macOS%20%7C%20Windows%20%7C%20Linux-2DD4BF?style=flat-square">
  <a href="https://zorgsocial.com"><img alt="ZorgSocial" src="https://img.shields.io/badge/by-ZorgSocial-8B5CF6?style=flat-square"></a>
</p>

---

ZorgDramaStudio is a non-linear video editor for creators and marketing teams. It has the editor you would expect: Source and Program monitors, a multi-track timeline, three-point editing, every trim tool, colour grading with scopes, keyframed effects, titles, captions, an audio mixer and loudness metering. It also has **Direct Studio**, which connects the editor to your [ZorgSocial](https://zorgsocial.com) account. You can generate images, videos and voice-overs with AI and drop them straight onto your timeline.

## Direct Studio

Open the **Direct Studio** tab (beside Properties) and sign in with your ZorgSocial account.

- **Create.** Pick **Image**, **Video** or **Audio** and one of the AI models your Zorg plan includes. The panel shows only the settings that model takes: aspect ratio (each chip is drawn in its own shape), resolution, duration, generated sound, voice and speed.
- **References.** Guide a generation with media from your project, your Zorg library, the frame under the playhead or a file: tag them in the prompt as `@image1`, `@video1`, `@audio1`, or use pictures as a video's first and last frame. Only what the chosen model takes is offered.
- **Enhance prompt.** Write a rough idea and press **✨ Enhance prompt**. Zorg's prompt enhancer rewrites it for the model you chose, using the skills you uploaded to Zorg, and the new text streams into the prompt box as it is written. Reference tags such as `@image1` are kept exactly as written.
- **Generate.** Generations run in the background, with progress and Cancel. Finished media is downloaded next to your project and lands in the **Direct Studio** bin with a thumbnail. **Add to timeline** places it at the playhead.
- **Assets.** Browse and search your Zorg asset library as a thumbnail grid, filter it by kind, select items and import them into the bin.
- **Built for agents.** Every Direct Studio action is also a `zorg.*` command. The CLI, the JSON control channel and the MCP server can sign in, generate and import exactly as the panel does.

Generations use your Zorg credits. Details and the command reference: [docs/zorg-studio.md](docs/zorg-studio.md).

## Drama Studio

Open the **Drama Studio** tab (beside Direct Studio) to make a whole micro drama from one brief. It uses the same ZorgSocial account.

- **Autopilot.** Write the story, pick the format (9:16, 16:9 or 1:1, 30 s to 3 min, language), music and a credit budget. The agent writes the drama, casts the characters and sets, then shoots it scene by scene. It reviews every take against the character sheets and reshoots what fails, scores it and cuts the final video. Turn autopilot off to approve the plan (cast, look and every scene) before anything is shot.
- **Never a blind run.** The feed streams the agents' thinking as they write it, every tool they use, each take with its review score and every scene cut. A header shows the phase, a progress bar, shots and scenes done, credits spent of the budget, time left and whether the live stream is connected.
- **Steer it while it works.** Type direction ("more close-ups", "end on a cliffhanger") and the producer answers. The next scenes are planned with it. **Approve**, **Resume**, **Stop** and **Budget** are in the header.
- **Memory.** Drama Studio remembers your lasting taste (style, language, pacing) from your briefs and notes and plans every new drama with it. The ✦ view shows what it remembers. Remove anything wrong or add your own.
- **Sessions.** Dramas are kept at Zorg. The list shows every drama with its status and progress, and opening one replays its whole log and follows it live again.
- **Into the edit.** Every take, scene cut and the final video have **Play** and **Add to timeline**.

Drama Studio runs as its own service (`drama-studio-agent/` in the Zorg monorepo, Google ADK). Details and the command reference: [docs/drama-studio.md](docs/drama-studio.md).

## The editor

ZorgDramaStudio keeps everything FilmCraft brings:

- **Editing:** Source/Program monitors, bins with thumbnails, three-point editing, ripple, roll, slip, slide, rate stretch and razor tools, the Trim and Slip monitors, dynamic trimming, multicam, nesting, markers and unlimited undo. All timing uses exact integer ticks, so edits never drift.
- **Colour:** a complete grading panel (basic correction, creative looks, curves, colour wheels, HSL secondary, vignette), live scopes and HDR working spaces.
- **Effects and motion:** keyframes with easing, masks and tracking, transitions, and a GPU compositor that works in linear light.
- **Audio:** a track and clip mixer with automation, Essential Sound, loudness meters and Text to Speech narration.
- **Titles and captions:** graphics and text layers, motion graphics templates, and subtitle tracks in SRT, VTT and broadcast formats.
- **Formats:** native H.264, HEVC, ProRes, VP9 and AAC decoding written from the public specifications, with hardware decoding where the system offers it. Export to H.264, ProRes, DNxHR, image sequences and audio formats, plus interchange through FCP7 XML, AAF and OTIO.
- **Crash-safe:** atomic saves, rolling auto-save and a crash-recovery journal.

The architecture, the control protocol and the parity notes inherited from FilmCraft are in [`docs/`](docs/).

## Get started

```sh
cargo run --release -p filmcraft                         # the desktop app, with a demo project
cargo run --release -p filmcraft -- --control 9886       # plus the JSON-lines control server
cargo run --release -p filmcraft-cli -- commands         # list every engine command
cargo run --release -p filmcraft-cli -- commands zorg    # the Direct Studio commands
```

The crates and binaries keep their `filmcraft` names, so changes from upstream merge cleanly.

### Developing against a local Zorg API

The build picks the server: development builds (`cargo run`) connect Direct Studio to `http://localhost:8000`, the Zorg API's development server, and release builds (`--release`) connect to `https://api.zorgsocial.com`. See [docs/zorg-studio.md](docs/zorg-studio.md#developing-against-a-local-zorg-api).

## Documentation

| | |
|---|---|
| [docs/zorg-studio.md](docs/zorg-studio.md) | Direct Studio: sign-in, generation, prompt enhancement, assets, the `zorg.*` commands |
| [CONTRIBUTING.md](CONTRIBUTING.md) · [docs/contributing.md](docs/contributing.md) | Setup, quality gates, how to add commands, effects, codecs and panels |
| [docs/architecture.md](docs/architecture.md) | Layers, data model, time base, command system, render and export |
| [docs/agents.md](docs/agents.md) · [docs/control-protocol.md](docs/control-protocol.md) | Driving the editor over MCP and the control channel |
| [docs/project-files.md](docs/project-files.md) | Project files, auto-save and crash recovery |

## License and credits

ZorgDramaStudio is licensed under either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.

**Full credit to FilmCraft.** ZorgDramaStudio is a fork of [FilmCraft](https://github.com/storytold/filmcraft), the open-source editor built by the ArtCraft team and the FilmCraft contributors ([docs/contributors.md](docs/contributors.md)). Nearly everything in the editor is their work. ZorgSocial maintains this fork and adds Direct Studio. The changes are listed in [NOTICE](NOTICE).

ZorgDramaStudio is not an ArtCraft product and is not endorsed by the ArtCraft team. The ArtCraft name and logos are the ArtCraft team's trademarks and are not used in this fork.

Third-party assets (fonts and test media) are attributed in [ATTRIBUTION.md](ATTRIBUTION.md).
