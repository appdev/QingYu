# Installing QingYu for an AI agent

These instructions are for an AI coding agent (Claude Code, Codex or another)
that a user asked to "install the QingYu skill and CLI". Follow the steps in
order and use the section for the agent you are. Ask the user before changing
their shell profile.

QingYu is a local-first notes app. Its documents are files on the user's
computer, and the `qingyu` command reads and writes them. The `quiet-md` skill
teaches you to use that command. Install both: the skill does nothing without
the command.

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

The skill lives in this repository at `skills/quiet-md/`. Install it with the
[skills](https://github.com/vercel-labs/skills) CLI (needs Node.js 22.20 or
later). The flags below install for the user (`-g`) without questions (`-y`);
without `-y` it stops to ask, and without `-g` it installs into the current
folder only. Cloning the repository takes up to a minute or two.

### Claude Code

```sh
npx skills add appdev/QingYu -g -a claude-code -y
```

This puts the skill in `~/.claude/skills/quiet-md/`.

### Codex

```sh
npx skills add appdev/QingYu -g -a codex -y
```

This puts the skill in `~/.agents/skills/quiet-md/`. (Codex's own skill
installer, putting it in `~/.codex/skills/quiet-md/`, works too, but
`npx skills update` then leaves it out.)

### Other agents

```sh
npx skills add appdev/QingYu -g -y
```

Add `-a <agent>` for your agent if the skills CLI knows it
(`npx skills add --help` lists them). Without Node.js, copy the folder
`skills/quiet-md/` from this repository into your agent's skills folder.

## 3. Check

```sh
qingyu --version
qingyu ls
```

`qingyu ls` lists the folders QingYu has open. If it says there are none,
the user can name the folder their notes are in and `qingyu folders add PATH`
puts it in QingYu's sidebar. Then tell the user it is installed, and that a
new session picks up the skill.
