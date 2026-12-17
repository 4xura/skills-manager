<img src="assets/skills-manager.png" width="72" height="72" alt="Skills Manager logo">

# Skills Manager

Skills Manager is a native Rust desktop app for local and GitHub-hosted AI skills. Install a skill once, choose which agents can use it, and update it from the same window.

![Skill library with Shared install and Claude link columns beside the package details.](docs/library.png)

## Open the app

Download the archive for your operating system from the [latest release](https://github.com/4xura/skills-manager/releases/latest).

- **Windows x64** · Extract `skills-manager-windows-x64.zip` and open `Skills Manager.exe`.
- **Linux x64** · Extract `skills-manager-linux-x64.tar.gz` and run `./skills-manager`.
- **macOS** · Open `Skills Manager.app` from a native Mac build.

[Build from source](docs/setup.md#build-from-source)

## 1. Add collections and sources

Open **Sources → Add collection** for each folder of skills or package catalogs. Here, **Studio** and **Engineering** appear in the same library.

![The Sources page lists the Studio and Engineering collection folders and the number of packages in each.](docs/images/collections.webp)

For a single skill or bundle, choose **Add source**. **Local folder** indexes the files in place. **GitHub repository** accepts `owner/repository` and reuses a registered checkout or clones it locally.

![Add a skill source with the GitHub repository tab selected and kepano/obsidian-skills entered.](docs/images/add-source.webp)

## 2. Install one shared copy

In **Skill locations**, click **Shared install**. For a bundle, check the skills you want. The example installs `outline` and `proofread`. An outlined amber dash means some skills are installed at that location. A solid purple check means all are installed.

![Install shared copy dialog with outline and proofread checked and style-guide unchecked.](docs/images/shared-install.webp)

Ordinary skills live in `~/.agents/skills/`, where Codex, OpenCode, Pi, and DeepSeek Harness can discover them. **Claude link** points Claude Code to the same files. Clearing the link keeps the shared copy.

![Writing-kit has all three skills installed in the shared location, with only some linked to Claude.](docs/images/skill-locations.png)

<details>
<summary>Work with several packages at once</summary>

Select packages with the left-hand checkboxes. The toolbar beneath the list offers **Install**, **Uninstall**, and **Categorize…** for the selection.

![Batch toolbar for two selected packages with Install, Uninstall, Categorize, and Clear actions.](docs/images/batch.webp)

</details>

## 3. Set an access rule for a shared skill

To turn off a shared skill for one reader, open **Settings → Shared-skill permissions**. Choose **Codex** or **OpenCode**, find the skill, and clear its checkbox. Each change takes effect in the saved profile. Use **Claude link** in the library to control Claude discovery.

![Shared-skill permissions in Settings with reader selection and searchable installed skills.](docs/images/shared-permissions.webp)

## 4. Organize and find skills

Choose **Edit** beside **Categories**. Click a swatch to change its color, edit a name, or use the arrows to reorder the sidebar. Choose **Save categories** when finished.

![Category editor with color swatches, editable names, ordering arrows, and the Save categories button.](docs/images/categories.webp)

Click a package’s tag to categorize the whole bundle, or check individual skills and choose **Tag selected skills…**. Select a category in the sidebar to filter the library. **Ctrl+F** (**Cmd+F** on macOS) searches package and skill names.

![The Editorial category and a search for proofread narrow the library to writing-kit.](docs/images/filter.webp)

Choose **All statuses → Partial** to find packages with missing skills. In package details, choose **All skills → Not installed** to see which ones are missing. The **Updates** page filters by Git status, including **Update available** and **Check failed**.

If another package supplies a skill with the same name, the library counts it as present. **Managed elsewhere** shows those skills. Sync and Uninstall only act on the selected package’s own installations.

![The status menu beside All sources, with available, installed and partially installed packages in the library.](docs/images/status-filter.webp)

## 5. Update GitHub skills

Choose **Check updates**. You can keep browsing, add a source, or cancel the check while it runs.

![Updates lists obsidian-skills one commit behind its upstream branch. A new check is running and can be canceled.](docs/images/check-updates.webp)

Under **Updates**, select a package that is behind and choose **Update source…**. The review lists any local changes. If the only changes are missing tracked files, select **Restore missing files before updating** to recover them from the current commit and fast-forward. For other changes, open **Changed paths** to see what needs attention.

Select **Sync skills installed in this profile** to refresh installed copies with their current agent selections. For edits made in a local source, select the installed skills in package details and click **Sync**.

If a package shows **Needs attention**, select its row for the full reason. After correcting a source folder or catalog pattern, click **Rescan** in package details. **Activity** also lists current package issues.

![Update review for writing-kit showing the two missing paths and the selected option to restore them.](docs/images/update-source.webp)

## 6. Uninstall and review the result

In **Installed**, clear **Shared install** or choose **Uninstall…**. Review the selected skills and destination before confirming.

![Uninstall review for release-notes showing the selected skill and shared installation folder.](docs/images/uninstall.webp)

Open **Activity** for the result. Here, the manager kept `references/checklist.md` because it had local edits. Uninstall also preserves source checkouts and files another package owns.

![Activity shows that uninstall preserved the modified release-notes checklist.](docs/images/activity.webp)

## 7. Move skills to another device

Open **Transfer → Export ZIP…** in the library. Select packages, or expand **Choose skills** to take part of a bundle. Under **Save ZIP as**, browse to your preferred filename and choose **Export ZIP**. Selecting package rows in the library preselects them for export.

![Export review showing two selected skills and the chosen ZIP filename](docs/images/export-zip.webp)

On the receiving device, open **Transfer → Import ZIP…** or drop the ZIP on the app. Preview its contents, choose the packages, and set the parent folder and new collection name. The preview shows the exact destination. **Import collection** adds the sources to the library. To recreate the saved installations as well, select **Also restore recorded installations and agent access**.

![ZIP import preview with package selection, destination folder and optional installation restore](docs/images/import-zip.webp)

The result shows the destination, completed packages, skips, and errors. **View sources** opens the registered collection, and **Copy report** copies the details. The report is also available in **Activity** for the session.

![Import result showing the collection location, completed package and restored selections](docs/images/import-result.webp)

[Portable archive contents and conflict handling](docs/setup.md#portable-zip-archives)

[Profile settings, agent discovery, and build instructions](docs/setup.md)

Official builds are free for personal, noncommercial use. Business or commercial use requires a separate paid written license. [Skills Manager Software License](LICENSE)
