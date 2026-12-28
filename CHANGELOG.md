# Changelog

All notable changes to Open Fan Control are documented here.
Format loosely follows [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased] — 2026-12-28

### Added
- **Theme-Tab** in the GUI — Material 3 inspired dark theme with six accent
  colours (Blau, Violett, Grün, Orange, Pink, Rot), a high-contrast
  accessibility mode (bigger text + stronger outlines) and a slider for the
  size of the chart axis ticks and point labels (8–32 px).
- Theme is persisted to `/etc/gigafan/theme.conf` and applied on startup.
- **Temperature history chart** (tab „Temperaturen"): 24 h line chart with
  CPU / GPU / Board / NVMe, 1 h / 3 h / 6 h / 12 h / 24 h time-window buttons
  and a clickable legend to toggle each series.
- History logging in the daemon (`/var/lib/gigafan/history.jsonl`, one sample
  every 3 s, capped at 24 h).
- `h2ram::history` module (load/append/trim) in the protocol crate.

### Fixed
- Theme is now applied at startup (was only applied after touching a theme
  control, so the app opened with the old hard-coded colours).
- Tab labels are readable in every state: the active tab shows accent
  background with contrast-aware text, inactive tabs always use light text.
- Selecting an accent colour now recolours the curve live.
- Point labels no longer run off the right edge or overlap — they wrap and
  stack in rows when space runs out.
- Axis labels (°C / %) were sitting inside the plot and colliding with the
  curve; the temperature axis now has its own tick row below the plot and
  the percent axis is right-aligned at the plot edge.
- Font-size slider now works live (state was cloned locally, so changes were
  not picked up until the next theme action).
- Accessibility mode no longer grows the font indefinitely (text styles were
  re-scaled on every apply).
- Chart background and grid follow the theme.

### Changed
- **Auto preset curve** always uses a colour different from the accent
  (green, or yellow when the accent is green itself) so the user curve and
  the auto curve stay distinguishable.
- The **AUTO toggle** in the header is tinted with the auto curve colour
  while AUTO is active.
- Light mode is temporarily removed — the theme tab is dark-only for now;
  the config keeps `dark = 1`.
- GUI window title/icon: logo as window icon.

### Notes
- Tested on Gigabyte X470 AORUS ULTRA GAMING (BIOS F66d), Ryzen 9 3950X,
  RX 7900 XT, CachyOS.
