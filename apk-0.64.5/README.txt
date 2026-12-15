SolidCraft 0.64.5 (versionCode 6400501) — Android + web artifacts

Fixes web Preferences at Playwright 400×850 hasTouch/isMobile (deviceScaleFactor=2):
  - eframe web get_display_size: when devicePixelContentBoxSize matches the CSS
    content box at DPR>1, apply DPR so egui points stay aligned with touch CSS coords
  - modal width clamps to min(content, viewport) so the card stays centered

APKs signed with the same debug keystore as prior 0.64.x QA builds.
Web bundle: trunk web-release of cursor/wasm-connect-0644-4ab1.

Each artifact has:
  <name>.00/.01    100 MiB split parts (APKs and web zip; full files exceed GitHub's 100 MiB limit)
  <name>.sha256    sha256 of the full file
Join: cat <name>.00 <name>.01 > <name>  (verify against .sha256)

GLES first-paint panic: see GLES-NOTE.txt (DeviceLost recovery already present).

Do not merge this track from the agent; QA only.
