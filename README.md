<p align="center">
  <img src="assets/local.chirag.Harbor.svg" width="96" alt="Harbor logo">
</p>

<h1 align="center">Harbor</h1>

<p align="center">
  Run several Claude Code sessions side by side, with git right next to them.<br>
  A small, fast Linux desktop app. Native Rust + GTK4, about 1 MB.
</p>

**What it is:** a desktop app for [Claude Code](https://docs.anthropic.com/en/docs/claude-code). Harbor is the window you run your Claude Code sessions in, with their repos, git, terminals and accounts around them.

- **Not an agent.** There's no AI inside Harbor. Every session is Claude Code itself, running on your machine with your own login.
- **Not an orchestration framework.** There are no pipelines or agent configs to write. The master chat is just another Claude Code session that's allowed to start and message the others.
- **Not a replacement for Claude Code.** Think of it as a terminal app made for Claude Code: it runs `claude` for you and gives each session a proper home.

<p align="center">
  <img src="docs/main.png" alt="Harbor: sessions on the left, a chat in the middle, source control on the right">
</p>

## What you see

- **Left: your sessions.** Grouped by repo, each with its branch, account and a status dot (working, ready, or waiting for you). Start a new one with **New session**: a chat, Claude's own terminal, or a plain shell. Sessions that don't belong to a repo go under **Home**.
- **Middle: the session.** Chat with Claude, pick the model, effort and permission mode, and see what it's doing in the background. Switch to **Claude terminal** any time without stopping the work. The 5-hour and weekly limit meters sit next to the input.
- **Bottom: terminals.** Open as many shells per session as you like for dev servers and builds, and restart any of them with one click.
- **Right: source control and files.** Staged and changed files with your VS Code file icons, commit, push, pull, and a commit graph. Click a file to see its diff, or browse the folder tree and read code with syntax highlighting.
- **Top: tabs** for the sessions you have open. They keep running when you switch away.

Two more things live in the sidebar:

- **Master chat** plans work and hands tasks to your sessions.
- **General** (the switch at the top) is a space for non-code work: a general agent that does tasks itself or starts sessions that work in parallel and report back.

| Diffs | Code | Accounts |
| --- | --- | --- |
| <img src="docs/diff.png" alt="Diff of a changed file"> | <img src="docs/files.png" alt="File tree and code viewer"> | <img src="docs/accounts.png" alt="Accounts screen"> |

## How it compares

<p align="center">
  <img src="docs/compare.svg" alt="Memory, download size and framework of Harbor, a plain terminal, MonoCode, Orca, October, Nimbalyst, VS Code and Cursor">
</p>

Harbor and a plain terminal are measured on a running Fedora desktop. The other memory figures are typical for each app with a few terminals open, not measured here. Download sizes come from each project's own Linux download.

**Which one to pick:**

- **A plain terminal**, if you let Claude write the code and don't read the changes yourself. Open a few tabs and run `claude` in each. There's nothing to install and it's the lightest option.
- **Harbor**, if you run several sessions and want to see what each one changed, read the diffs and commit, without opening an editor.
- **VS Code or Cursor**, if you write and edit a lot of the code yourself.
- **Orca, October or Nimbalyst**, if you want more on top: agents that message each other, line-by-line review comments, phone apps.

## Install

One line, on Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/Chiragbisht/harbor/main/get.sh | sh
```

This installs the app for your user: it shows up in your app menu with its icon, and `harbor` runs it from a terminal. If GTK 4, VTE or GtkSourceView are missing, it installs them with your package manager (asking for your password once).

**Updates:** when a new version is out, an **Update** button appears at the bottom of the sidebar. Click it, then **Restart**. (Running the install line again does the same.)

You also need [Claude Code](https://docs.anthropic.com/en/docs/claude-code) installed and signed in.

**Works on:** Fedora 40+, Ubuntu 24.04+, Debian 13+, Linux Mint 22+, Pop!_OS 24.04+, Arch, Manjaro, openSUSE Tumbleweed. Any desktop (GNOME, KDE, others), Wayland or X11. Older releases such as Ubuntu 22.04 or Debian 12 have too old a GTK. Mac and Windows aren't supported.

To remove it (your sessions and settings are kept):

```sh
curl -fsSL https://raw.githubusercontent.com/Chiragbisht/harbor/main/get.sh | sh -s -- --uninstall
```

<details>
<summary>Build from source instead</summary>

You need Rust and the development packages:

```sh
# Fedora
sudo dnf install gtk4-devel vte291-gtk4-devel gtksourceview5-devel
# Debian / Ubuntu
sudo apt install libgtk-4-dev libvte-2.91-gtk4-dev libgtksourceview-5-dev
# Arch
sudo pacman -S gtk4 vte4 gtksourceview5

git clone https://github.com/Chiragbisht/harbor.git
cd harbor
./install.sh
```

</details>

## Several Claude accounts

Open **Accounts** at the bottom of the sidebar to add a login (for example "work"), sign in again, or remove one. Each session picks its account, so logins never mix. Accounts are plain folders in `~/.claude-accounts/<name>`, the same ones Claude Code uses with `CLAUDE_CONFIG_DIR`.

## Privacy

Harbor is a local wrapper. It runs the `claude` and `git` you already have, as your user, like a terminal would. It needs no special permissions and stores no tokens.

- Signing in is Claude Code's own browser flow. Harbor never sees a password.
- Git uses whatever already works on your machine (SSH keys, `gh`, a credential helper).
- Once a day Harbor asks GitHub whether a newer release is out (an ordinary request to GitHub's public API, nothing about you or your work). Set `HARBOR_NO_UPDATE_CHECK=1` to turn it off. Copies built from source don't check.
- The limit meters come from Claude Code's own reports. If there's nothing yet, Harbor may ask Anthropic's usage endpoint once with the account's existing login.

<details>
<summary><b>For developers</b></summary>

### `harbor ctl`

The running app listens on `$XDG_RUNTIME_DIR/harbor.sock` (private to your user). The master chats use it to direct sessions, and you can too:

```sh
harbor ctl list
harbor ctl read <session> [n]
harbor ctl send <session> <message>
harbor ctl new <project> <name> [--worktree] [--account A] [--model M] -- <task>
harbor ctl spawn <name> [--account A] [--model M] -- <task>
```

### Releases

Pushing a version tag builds Harbor on GitHub (x86_64 and ARM) and publishes the release that `get.sh` installs:

```sh
git tag v0.1.2 && git push origin v0.1.2
```

### Testing

`devtools/` runs Harbor in a hidden Xvfb display with its own config and socket, so a test copy never touches your real one:

```sh
devtools/make-test.sh /tmp/harbor-test
devtools/run-x.sh /tmp/harbor-test
devtools/stop-x.sh
```

### Layout

```
src/main.rs          start-up, theme, `harbor ctl` entry point
src/model.rs         saved state (~/.config/harbor/state.json), accounts
src/git.rs           git commands
src/icons.rs         VS Code file icon theme loader
src/usage.rs         5-hour / weekly limit readings
src/style.css        the whole look
src/ui/mod.rs        window, sidebar, sessions, dialogs
src/ui/accounts.rs   Claude accounts screen
src/ui/chat.rs       chat view over Claude Code's stream-json protocol
src/ui/master.rs     master chats, `harbor ctl` server, report-back
src/ui/git_panel.rs  source control panel
src/ui/files.rs      files tree
src/ui/diff.rs       diff and file pages
src/ui/dock.rs       per-session terminals
```

</details>

## License

MIT. See [LICENSE](LICENSE).
