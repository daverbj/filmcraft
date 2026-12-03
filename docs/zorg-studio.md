# Direct Studio

Direct Studio connects the editor to a [ZorgSocial](https://zorgsocial.com) account. It covers three things:

- **Create:** generate **images**, **videos** and **voice-overs** with the AI models your Zorg plan includes, guided by reference media from your project, your Zorg library or the frame under the playhead.
- **Enhance prompt:** let Zorg's prompt enhancer rewrite a rough idea for the model you picked. The enhancer uses the skills you uploaded to Zorg, and the result streams into the prompt box as it is written.
- **Assets:** browse and search your Zorg asset library and import images, videos and audio.

Generated and imported files are downloaded next to the project, in a `Direct Studio` folder. They are added to the **Direct Studio** bin of the Project panel, and each import is one undo step. Generations use your Zorg credits.

## Signing in

Open **Window ▸ Direct Studio**. In the default workspace it is a tab beside Properties.

1. Sign in from the account button at the top right of the window (**Sign in**), with your Zorg email and password, or an access token if you signed up with Google. The dialog shows which server this build uses (see [Which server](#which-server)). Direct Studio, Drama Studio and Retouch Studio need the account; the rest of the editor does not.
2. If your account signs in with Google or two-step sign-in, tick **Use an access token** and paste a token instead.

The session is saved in `<data dir>/zorg/account.json`, and only your user account can read that file. The session renews itself while the saved refresh token is valid. **Sign out** (click your initial at the top right) forgets the session.

No command returns tokens, and the panel's inspectable state (`ui.inspect`) never contains the password or token.

## Which server

The build decides, and there is no setting to change it. The app does not show which server it uses
(`zorg.account` reports it for automation):

| Build | Server |
|---|---|
| Development (`cargo run`, `cargo build`: `debug_assertions` on) | `http://localhost:8000`, the Zorg API's development server |
| Release (`cargo build --release`, the packaged app) | `https://api.zorgsocial.com` |

A session belongs to the server that issued it. A saved session from the other kind of build is not used, so you sign in again (the email is kept).

## Create: the chat

Create works like a chat. Each generation is a message: your prompt (with its references and settings) on the right, and Zorg's reply on the left. While Zorg works, the reply is a placeholder in the shape you asked for, with progress and **Cancel**. When it's done, the reply shows the result:
- **Media.** Videos scrub under the pointer, and a click plays the result in the Source monitor.
- **Actions.** **Add to timeline**, **Play**, **Use as reference** (attach it to your next request) and **Reuse prompt** (put the prompt, settings and references back in the composer).
- **Failures.** A failed generation says why and offers **Edit and retry**.

The composer stays at the bottom:
- **References** you've attached (see below), each with its tag.
- **The prompt.** **Enter** generates and **Shift+Enter** starts a new line. The empty chat offers a few starting ideas.
- **The toolbar:**
  - **+** attaches references.
  - **Image / Video / Audio** picks what to make.
  - The **model** chip opens the models of that kind, with a search box. A catalogue can be long: there are 68 image models. Enter picks the first match.
  - The settings chips change with the model: aspect ratio, resolution, duration and sound for video, voice and speed for audio. **Auto** length (Seedance 2.5) lets the model choose the clip's length.
  - **Enhance** rewrites the prompt with your Zorg skills.
  - The round button sends.

Menus open above their chip, towards the middle of the panel; a click outside or Escape closes them. When the panel is narrow (docked), the settings fold into one **Settings** chip (or its icon), Enhance becomes an icon, and kind shows as icons, so the toolbar stays on one row.

## Sessions

Every chat is a session in your Zorg account. These are the same sessions ZorgSocial's web Direct Studio keeps, so a chat started in either place opens in the other.

- **Saving.** A chat is saved when a generation is sent and again when it finishes (or fails). There's no save button. The bar above the chat shows the session's title and whether it's saved. The title comes from the first prompt.
- **Sessions list.** It's a sidebar beside the chat when the panel is wide, and a drawer (the ☰ button) when it's narrow. It shows each session's last result, generation count and how long ago it changed, most recent first, 30 at a time with **Load more**.
  - Click a session to open it.
  - Hover it to **rename** (Enter saves, Escape cancels) or **delete** it (asked first; this can't be undone, and it is gone from the web too).
- **New chat.** Starts an empty session.
- **While a generation runs.** You can't switch sessions or start a new one until it finishes or you cancel it, so its result lands in the right chat.
- **Opening a session.** Results and references are fetched for previews. **Play** and **Add to timeline** import a result into the Direct Studio bin first, once.
- **Models.** Models are stored as the web names them (`openrouter-image:…`, `openrouter-video:…`, `openrouter-tts:…`). Older web models (such as `nano-banana`) are shown by their names.
- **Not stored.** Settings the web format has no place for (aspect ratio, duration, voice) live only in the editor's copy of the chat. A reopened turn shows its kind and model.

## References

Attach reference media with **+** in the composer. The menu says what the chosen model takes ("first & last frame · or up to 9 images, 3 videos, 3 audio"):

- **Project media**: any image, video or audio file in the project. You can also drag items from the Project panel onto the chat.
- **Zorg library**: Assets switches to picking mode; click media to attach or detach it, then **Done**.
- **Frame at playhead**: a still of the Program monitor (`zorg.captureFrame`).
- **Choose file…**: files from disk.

Each reference is tagged in the order it was added, per kind: `@image1`, `@image2`, `@video1`, `@audio1`. Click a tile to put its tag in the prompt.

Video models can take pictures in one of two ways, as on the web: as **References** (guiding subject, style or motion) or as **First → last frame** (the video starts on the first picture you attached and ends on the second). A model that offers both shows a mode chip in the toolbar; References is the default. A model with frames only is always in frame mode, and a model without frames never is. Frame mode takes pictures only, and at most as many as the model has frames; the composer says when to switch. One request never mixes frames and references, which the API refuses. The enhancer is told the mode (`image_mode`).

A model's rules (which kinds, how many, audio needing a picture) are checked before anything is sent, and the composer says what to change.

Local files are uploaded to Zorg (`POST /upload/<kind>`, up to 100 MB: JPEG, PNG, GIF, WebP, MP4, MOV, AVI, MP3, WAV, OGG, M4A, AAC) when you enhance or generate, once per file per session. The enhancer also sees the reference images.

## Previews

Video thumbnails scrub: move the pointer across a reference, a result in the chat or a library video to see its frames. Library videos are downloaded (up to 250 MB) into `<data dir>/zorg/thumbs` for this. Click a finished generation's picture to play it in the Source monitor.

## Commands

Every panel action is a `zorg.*` engine command, so the CLI, the control channel and MCP can do the same things:

| Command | Params | What it does |
|---|---|---|
| `zorg.account` | – | Signed in? Which email, and the build's API address and environment. |
| `zorg.signIn` | `{email, password, wait?}` or `{token, refreshToken?, email?}` | Starts a session with the build's API. |
| `zorg.signOut` | – | Forgets the session. |
| `zorg.models` | `{kind: image\|video\|audio, refresh?, wait?}` | The models of a kind, with the aspect ratios, resolutions, durations and voices each one takes. |
| `zorg.enhance` | same as `zorg.generate` | Rewrites `prompt`. Tags like `@image1` are kept exactly as written. |
| `zorg.generate` | `{kind, model, prompt, aspectRatio?, resolution?, duration?, generateAudio?, voice?, speed?, references?, dir?, wait?}` | Generates, downloads and imports. `references`: `[{path\|url\|item, kind?, role?: reference\|firstFrame\|lastFrame}]` (frames or references, not both). |
| `zorg.captureFrame` | `{target?: program\|source}` | Saves a PNG still of a monitor to use as a reference. |
| `zorg.assets` | `{kind?, search?, page?, wait?}` | One page (50 items) of the asset library. |
| `zorg.importAssets` | `{ids: [...]}` (from `zorg.assets`) or `{assets: [{url, name?, kind?}]}` | Downloads assets and imports them. |
| `zorg.importDownloaded` | – | Imports finished downloads into the bin. The desktop app runs it every frame. |
| `zorg.place` | `{item, track?}` | Places an item at the playhead. |
| `zorg.thumbnails` | – | Fetches preview sources (images, and videos up to 250 MB) for the listed asset page. |
| `zorg.sessions` | `{skip?, wait?}` | The account's sessions, 30 at a time. |
| `zorg.openSession` | `{id, wait?}` | Makes a session the chat (not while one of its generations runs). |
| `zorg.newSession` | – | An empty chat. |
| `zorg.renameSession` | `{id, title, wait?}` | |
| `zorg.deleteSession` | `{id, wait?}` | Deletes it for good, on the web too. |
| `zorg.fetchMedia` | – | Fetches previews of the chat's results and references and the sessions' last results. |
| `zorg.importTurn` | `{turn, then?: place\|play, wait?}` | Uses a chat result: imports it if needed, then places or plays it. |
| `zorg.state` | – | Everything the panel shows: models, assets, enhancements, generations, pending downloads. |

Network steps run as background jobs. `jobs.list` shows them and `jobs.cancel` stops them. Pass `wait: true` to run a step inside the call instead.

```sh
filmcraft-cli exec zorg.signIn token=$ZORG_TOKEN
filmcraft-cli exec zorg.models kind=video wait=true
filmcraft-cli --project p.fcproj --save exec zorg.generate kind=image model=<id> prompt="a neon city at night" aspectRatio=16:9 wait=true
```

## Building

The HTTPS client is the engine's `zorg` feature. The desktop app and the CLI turn it on by default, and the web build leaves it off. Without the feature the panel says this build cannot connect, and every network command refuses.

The client code is in `crates/zorg`, the commands in `crates/engine/src/zorg_studio.rs`, and the panel in `crates/ui-egui/src/panels/zorg_studio/`.

## Developing against a local Zorg API

Debug builds talk to `http://localhost:8000`, the address the Zorg API's development server answers on:

```sh
# in quantimed-marketing-suite-api/ (needs MongoDB and Redis running)
uvicorn src.main:app --host 0.0.0.0 --port 8000 --reload

# in this repository
cargo run -p filmcraft
```

Release builds always use production; build without `--release` to test against your local API.
