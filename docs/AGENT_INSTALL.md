# Installing QingYu for an AI agent

These instructions are for an AI coding agent (Claude Code, Codex or another)
that a user asked to "install the QingYu skill and CLI". Follow the steps in
order and use the section for the agent you are. Ask the user before changing
their shell profile.

QingYu is a local-first notes app. Its documents are files on the user's
computer, and the `qingyu` command reads and writes them. The `qingyu` skill
teaches you to use that command. If the user already connects to the intended
library through QingYu MCP and only wants the skill, skip to step 2. The
desktop `qingyu mcp` server exposes `quiet` and `quiet_run`. Older versions
may expose `search_notes` and `read_note` instead. Keep tokens out of chat.

## 1. Find or install the `qingyu` command

Check first:

```sh
qingyu --version
```

If it prints `qingyu <version>`, go to step 2. Otherwise the command ships
inside the QingYu app:

- **macOS:** the app is usually at `/Applications/Quiet.app` (Finder shows it as
  QingYu, 轻羽 or 輕羽 by language; the bundle keeps the `Quiet.app` name so
  updates find it; it may also be in `~/Applications/Quiet.app` or
  `/Applications/QingYu.app`). Ask the user to open QingYu and click
  **Settings › Agent › Install Command** (设置 › Agent › 安装命令行工具), or
  find the bundled `qingyu` binary and link it yourself (no administrator
  password needed):

  ```sh
  cli=""
  for app in /Applications/Quiet.app ~/Applications/Quiet.app /Applications/QingYu.app ~/Applications/QingYu.app; do
    if [ -x "$app/Contents/MacOS/qingyu" ]; then
      cli="$app/Contents/MacOS/qingyu"
      break
    fi
  done
  if [ -n "$cli" ]; then
    mkdir -p ~/.local/bin
    ln -sf "$cli" ~/.local/bin/qingyu
  fi
  ```

  Verify that `~/.local/bin/qingyu --version` prints `qingyu <version>` (do not
  leave a broken symlink if no bundled `qingyu` binary was found). If
  `~/.local/bin` is not on `PATH`, ask the user before adding
  `export PATH="$HOME/.local/bin:$PATH"` to `~/.zprofile` (or their shell's
  profile), and use `~/.local/bin/qingyu` in the meantime.
- **Windows:** the installer puts `qingyu.exe` on the user's `PATH`; open a new
  terminal. On a fresh install it is at `%LOCALAPPDATA%\Programs\Quiet\qingyu.exe`
  (beside `quiet_md.exe`). If `qingyu` is still not found in a new terminal,
  check that path and ask the user before adding its folder to the user `PATH`
  (or invoke it by full path in the meantime).
- **Linux:** in the `.tar.gz` package, `qingyu` is in the `bin/` folder,
  beside `quiet_md`: link it into a folder on `PATH`, e.g.
  `mkdir -p ~/.local/bin && ln -sf <package>/bin/qingyu ~/.local/bin/qingyu`.
  The AppImage runs it when called through a link named `qingyu`:
  `mkdir -p ~/.local/bin && ln -sf /path/to/quiet-md-*.AppImage ~/.local/bin/qingyu`.
  If `~/.local/bin` is not on `PATH`, ask before adding it to the user's shell
  profile.

If the user is working from a source checkout of this repository rather than a
packaged app, you can also install the CLI directly with Cargo:

```sh
cargo install --path crates/cli
```

If QingYu is not installed, its app has no `qingyu` binary inside, or `qingyu
--version` is below 0.2.0 (versions without 连接 Agent / Agent Connector in
Settings, which also lack commands the skill uses), tell the user to update to
the latest QingYu from https://qynotes.com and open it once, then continue.

## 2. Install the skill

Install [the skill](../skills/qingyu/SKILL.md) with the
[skills](https://github.com/vercel-labs/skills) CLI from the project where
you want to use it. This requires Node.js with `npx`.

```sh
npx skills add appdev/QingYu
```

For a user-wide installation, choose one of the commands below. The
`-g` flag applies to all projects and `-y` skips confirmation prompts.

### Claude Code

```sh
npx skills add appdev/QingYu -g -a claude-code -y
```

This puts the skill in `~/.claude/skills/qingyu/`.

### Codex

```sh
npx skills add appdev/QingYu -g -a codex -y
```

This puts the skill in `~/.agents/skills/qingyu/`. (Codex's own skill
installer, putting it in `~/.codex/skills/qingyu/`, works too, but
`npx skills update` then leaves it out.)

### Other agents

```sh
npx skills add appdev/QingYu -g -y
```

Add `-a <agent>` for your agent if the skills CLI knows it
(`npx skills add --help` lists them). Without Node.js, copy the folder
`skills/qingyu/` from this repository into your agent's skills folder.

## 3. Check

For the desktop CLI, run `qingyu --version` and `qingyu help`. For an existing
MCP connection, list its tools. Neither check requires reading or editing
notes. Start a new agent session to pick up the `qingyu` skill.
