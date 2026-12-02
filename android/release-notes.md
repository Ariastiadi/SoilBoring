SoilBoring 1.1.0. The server behind https://soilboring.vercel.app now runs on Rust instead of Python. Logs, projects, accounts and passwords carry over unchanged, so you sign in as before.

- **Activity log** says what changed in words: "Klien diubah (Jenis: Kontraktor → Pemerintah)" instead of internal field names and record IDs. On a phone each change is one block.
- **Large amounts** such as Rp 12.500.000.000 shrink to fit their tile instead of breaking in the middle of the number.
- **Vendor evaluations** are named by vendor and date, not by an internal code.
- **Client cards** only appear for roles that can open them; field and lab staff no longer get an error page.
- **Phone layout**: the dashboard's latest logs and the empty sample list read properly on a narrow screen.

Android 8.0 or newer. Install `soilboring-v1.1.0.apk` below over the old version (same signing key), or let Obtainium / Komi Store update it from `https://github.com/Ariastiadi/SoilBoring`.
