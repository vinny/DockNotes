# Privacy Policy — DockNotes

**Effective date:** 2026-12-19

DockNotes is a local desktop notes utility for Windows. Your notes stay on your computer: **we do not collect, store, transmit, or sell any personal data.**

## What the app stores locally
- **Encrypted notes database:** Titles and bodies are stored in `%LOCALAPPDATA%\DockNotes\notes.db` (SQLite) and encrypted with AES-256-GCM.
- **Encryption key:** A randomly generated 256-bit key is sealed with Windows DPAPI (tied to your Windows user account) and saved in `%LOCALAPPDATA%\DockNotes\master.key`.
- **Settings and diagnostics:** Preferences (such as language, edge position, and monitor behavior) are saved under `HKCU\Software\DockNotes`. If you click **Copy diagnostics**, the local log file (`%LOCALAPPDATA%\DockNotes\diagnostics.log`) is copied to your clipboard only when you request it. Nothing is uploaded automatically.
- **Optional folder sync:** If you explicitly enable **Sync Folder**, DockNotes writes plain `.md` files to `Documents\DockNotesSync` so your chosen cloud client (such as OneDrive or Dropbox) can sync them. Leave this option off if you want notes to stay encrypted only.

## Network access
- **Microsoft Store (MSIX) version:** Makes **zero** network requests. Updates are handled exclusively by the Microsoft Store.
- **Standalone (GitHub) version:** Only connects to `api.github.com` / `github.com` over HTTPS when you explicitly click **Check for updates** (or run `--check-update`). No telemetry, analytics, or crash reports are ever sent.

## Contact
If you have any questions about this policy, open an issue at:
https://github.com/vinny/DockNotes/issues
