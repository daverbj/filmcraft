# Drama Studio

Drama Studio is an autopilot agent that makes micro dramas, followed live from the editor. The
service (`drama-studio-agent/` in the Zorg monorepo, built on Google ADK) does the work:

1. Plans the drama.
2. Casts the characters and builds the sets.
3. Shoots each scene: it plans the shots just in time, renders them, reviews each take and
   reshoots any that fail.
4. Scores it.
5. Cuts the final video.

The editor shows all of it and steers it.

## The panel

Open the **Drama Studio** tab (Window ▸ Drama Studio). It uses the account signed in to Direct
Studio.

- **Top bar.** Dramas (the list), ✦ Memory, + New drama.
- **List.** Every drama of the account, with its status and a progress bar. It sits beside the
  drama when the panel is wide; on a narrow panel the list button switches between the list and
  the drama.
- **New drama.** A brief, then the format:
  - aspect: 9:16, 16:9 or 1:1;
  - length: 30, 60, 90, 120 or 180 s;
  - language;
  - Autopilot, or stop after planning for approval;
  - Music;
  - a credit budget.
- **Header.** One slim row: the status, a live dot (green while the stream is connected, amber
  while it reconnects) and the actions: **Plan** (or **Review plan** while it waits),
  **Resume**, **Stop** and the budget (★). Under it, a thin progress bar and one line with what
  the agent is doing, the percentage, shots and scenes done, credits spent of the budget and the
  time left.
- **Plan.** It opens by itself when a plan waits for approval, and **Plan** reopens it any time.
  It shows:
  - the story: title, logline, genre, language, aspect and length;
  - the look;
  - the cast, each character with their look and voice;
  - the sets;
  - every scene: length, transition, summary, beats, who is in it, where, and the mood;
  - the music.

  While it waits, its footer takes a change request. **Revise plan** has the showrunner rewrite
  the plan from it, keeping the last draft as a base, and its thinking streams in meanwhile.
  **Approve & shoot** starts production.
- **Feed.**
  - Your messages (the brief, your direction) and the producer's replies.
  - What was remembered.
  - Each agent's thinking: streamed live in a violet box while it writes, then folded to its
    first line (a click opens it).
  - Tool activity: a run of steps is one line, with how many there were.
  - Retries.
  - The plan, as a one-line card that opens it.
  - The cast pictures.
  - Messages rendered as Markdown (lists, bold, code) with egui_commonmark. Clips and pictures an
    agent mentions by address show as previews under the message, not as links.
  - Each character's cast voice, playable.
  - Each take and scene cut as a compact row: its frame, small Play and Add buttons, and the
    review score (the first issue shown when a take is sent back).
  - The score, and the final cut as the last message.

  Media rows have **Play** (Source monitor) and **Add to timeline**. Media is imported into the
  **Direct Studio** bin.
- **Composer.** Direction for the agent. The producer answers in the feed, and the director plans
  the scenes not planned yet with it. Lasting preferences go into memory.
- **Memory.** What Drama Studio remembers about your taste. Every new drama is planned with it;
  ✕ forgets an item, **Remember** adds one.

## Commands

Every panel action is a command (CLI, control channel, MCP):

| Command | Parameters | |
|---|---|---|
| `drama.list` | `skip?` | the account's dramas |
| `drama.open` | `id`, `follow?` | open one and stream its log |
| `drama.follow` | | follow the open drama (reconnects; resumes after the last event) |
| `drama.refresh` | `id?` | re-read the record (the panel does this when the log says it changed) |
| `drama.close` | | |
| `drama.create` | `brief`, `aspectRatio?`, `seconds?` (15–600), `language?`, `autopilot?`, `music?`, `maxCredits?` | start a drama |
| `drama.approve` / `drama.resume` / `drama.cancel` | `id?` | |
| `drama.replan` | `text?`, `id?` | rewrite a plan that waits for approval, from `text` and the notes |
| `drama.note` | `text`, `id?` | direction; the producer answers |
| `drama.budget` | `maxCredits`, `id?` | |
| `drama.delete` | `id` | |
| `drama.memory` / `drama.remember` / `drama.forget` | — / `text` / `id` | |
| `drama.use` | `url`, `then?` (`play`/`place`) | bring a take, scene cut or the final into the project |
| `drama.state` | | everything the panel shows |

The background commands also take `wait: true`.

## The service

The service address is fixed by the build. Development builds use `http://127.0.0.1:8010` (run
`uv run uvicorn main:app --port 8010` in `drama-studio-agent/`). Release builds use
`https://drama.zorgsocial.com`. In development builds only, the environment variable `ZORG_DRAMA_URL`
overrides it; a release build always uses production. Requests carry
the Direct Studio session; an expired one is renewed through the API.

The live log is `GET /drama/projects/{id}/events?after=<seq>` (server-sent events). It carries:

- saved events (`id:` is the sequence number);
- `delta` items, the agents' thinking and text token by token (live only; each whole thought is
  saved as a `thought` event);
- a `progress` snapshot after every saved event;
- `end` when the drama stops running.

The stream stays open while the producer is still answering a note.
