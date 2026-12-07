# Setup and builds

## Choose a profile and appearance

Open **Settings** to set the shared agents root, Claude and Codex configuration roots, and the active OpenCode `opencode.json` or `opencode.jsonc` file. Choose **Dark** or **Light**, then **Save settings**. The full software license is available below the save button.

![Settings in light mode with the installation profile paths and appearance selector.](images/profile.webp)

The shared root defaults to `~/.agents`. Skills Manager honors `CLAUDE_CONFIG_DIR` and `CODEX_HOME` for the initial client roots. The application’s settings and Git checkout cache can be isolated with `SKILLS_MANAGER_HOME`. Installation paths are set separately in **Settings**.

## Use existing collections and installations

Inside the 4-ai workspace, Skills Manager finds the existing skills collection automatically. An earlier single-collection setting is imported on launch. **Sources → Add collection** registers additional folders. Removing a collection unregisters its path. **Forget source** removes an individual registration and preserves its checkout and installed files.

**Installed** reads ownership records in `~/.agents/install-manifests`, including those created by the earlier scripts. **External** marks a same-name installation outside the package’s ownership. **Other profile** identifies records that belong to different profile roots. This can happen when WSL shares the Windows agents directory. Run the Linux app in WSL to manage a Linux profile.

## How agent discovery works

Ordinary skills use one installed directory at `~/.agents/skills/<name>`. Claude Code uses a directory junction on Windows or a symbolic link on Linux and macOS. Custom profiles can also use discovery links for Codex and OpenCode. A bundle may provide a separate Claude instruction variant.

**Settings → Shared-skill permissions** shows access for installed shared skills in the saved profile. Skills Manager can maintain a path-specific Codex setting or a skill-specific OpenCode permission when a shared skill is disabled for one agent. Project and administrator policies can further restrict individual sessions. Restart Codex after changing its skill settings. [Codex skill settings](https://learn.chatgpt.com/docs/build-skills) · [OpenCode permissions](https://opencode.ai/docs/skills/) · [Pi discovery](https://docs.pi.dev/latest/skills) · [DeepSeek Harness discovery](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/subsystems/skills.md#local-discovery-priority)

## Portable ZIP archives

**Transfer** is available in the library, Installed, and Sources views. An export contains the selected source skill folders, support files, declared package resources, repository notices, category names and colors, and recorded install selections. ZIP paths are relative. Unix executable permissions travel with the files, and the installer expands profile path substitutions on the receiving device.

The archive captures library sources. Edits made only to installed copies need their own backup. Git history, local agent configuration, ownership receipts, discovery links, caches and private dotenv files are excluded. A GitHub source arrives as an offline snapshot with a link to its original repository. Register a live checkout to receive Git updates.

Imports default to a new folder under the app data directory’s `imports/` folder. Choose another parent or collection name in the preview. The app skips package IDs already present in the library and requires a fresh destination folder. Importing the library alone leaves agent installations untouched. Optional restore recreates shared files and discovery links under the current profile and reports any installation conflicts separately. Existing category names keep their destination colors.

The two collection-specific adapter packages travel with their source code. To install them, supply the original trusted `.installer` helper in the imported collection. Import does not execute a helper from the ZIP.

Plain ZIPs can contain a single `SKILL.md` at the root or multiple skill directories under a wrapper. Each outermost skill directory becomes a package with its supporting files. Plain ZIPs have no saved agent selections.

The reader supports stored and Deflate ZIP entries. Transfer limits are 8 GiB unpacked, 512 MiB per file, 8 MiB per skill manifest or archive manifest, and 100,000 paths. Linked entries, ambiguous filenames, unsafe paths, and corrupt selected payloads produce a visible error. A failed export preserves an existing ZIP. A failed extraction keeps the staged files out of the library.

## Build from source

From the project directory, use Rust 1.88 or newer and the platform’s native build toolchain.

```sh
cargo build --release --locked
cargo test --release --locked
cargo run --release --locked -- --list
```

The last command prints the library without changing any installations. Repeat `--collection /path/to/skills` to select multiple collection roots for one launch. To include the live GitHub integration test, run `cargo test --release --locked -- --include-ignored`.

On a Mac, `sh packaging/macos.sh` builds and ad-hoc signs `dist/macos/Skills Manager.app`. The manual [Build desktop apps workflow](../.github/workflows/desktop.yml) tests and packages each platform on its native OS.

Git is required for GitHub sources and recipes that read from Git HEAD. Ordinary local installs run in Rust. The two collection entries with custom client adapters use the original helper, Python 3.11 or newer, and the package’s shell. On macOS, recipes using Bash 4 syntax need Bash 4 or newer on the app’s PATH.

[Back to the illustrated guide](../README.md)
