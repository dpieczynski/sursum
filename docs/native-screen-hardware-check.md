# Hardware check: the native screen on the pilot Pi 5 (ADR 0032)

Every item below passed on the pilot Pi 5 on 2026-12-03 and 2026-12-04 (results in ADR 0032,
which was accepted then). Run it again on new hardware, or after a change to the screen, its
unit or the kernel command line, with the TV (or the projector) on HDMI0. Nothing of it could be tried without the
hardware. Write the results into the roadmap's T1 line and into ADR 0032 when accepting it, as was
done for WPE (ADR 0027).

## Getting it onto the Pi

1. Build an image and its system update from the branch: run *Device image (trial)*
   (`image.yml`) by hand on the branch, or `just image` locally (signed with your key). The trial
   image is signed with a throwaway key: use a local `just image` for the pilot Pi, which accepts
   only updates signed with the real key.
2. Install the `.sursum-system` from the remote (O programie → Zainstaluj aktualizację), outside a
   service. The trial is a safety net: if the screen never connects, `/healthz/trial` stays 503 and
   the device rolls back to the old system by itself within about three minutes.
3. Keep an SSH session open (`ssh admin@sursum.local`): `journalctl -u sursum-kiosk -f` shows the
   screen's log (`drawing on the display` with the mode it chose).

## Checks

| # | What | How | Pass |
|---|---|---|---|
| 1 | **First frame** | Power the Pi on with the TV on; watch from power-on to the logo (an HDMI capture if at hand) | black → logo; no console text, no cursor, no flash of anything else. During a restart (a reboot, a system update) the TV may show its own "no signal" message for a moment while the Pi outputs nothing: that is the TV's, not the Pi's |
| 2 | **1080p60 kept** | `journalctl -u sursum-kiosk -b \| grep 'drawing on the display'`; the TV's info button | `width=1920 height=1080 refresh=60`; the TV says 1080p60, also with a 4K TV; `setting the display's mode again` never repeats every second (that would mean vc4 reports the mode back differently, or a link keeps going bad, and the screen sets the mode again and again) |
| 3 | **Late display** | Boot with the TV off (or unplugged); before switching it on, ask the trial health (the image has no curl): `python3 -c 'import urllib.request as r; print(r.urlopen("http://127.0.0.1/healthz/trial").status)'` (a 503 shows as an `HTTPError`), or `wget -S -O /dev/null http://127.0.0.1/healthz/trial 2>&1 \| grep HTTP/` where wget exists; switch it on a minute later | `200` while the TV is still off (the forced connector counts as a display, so an unattended update's trial passes); the logo (or the live slide) appears within ~1 s of the TV showing a picture; 1080p60 |
| 4 | **HDMI replug** | During a slide, pull the HDMI cable for 10 s and put it back; also TV off/on by hand, and standby then on from the remote (HDMI-CEC over `/dev/cec0`, ADR 0012) | the slide comes back each time; the journal may show `setting the display's mode again` once (with its `why`); still 1080p60; CEC standby and wake work while the screen holds the display |
| 5 | **Crossfade smoothness** | Step through a song with the default 250 ms crossfade, black and logo on and off; with a verse live under the logo (and under black), tap a picture item, then another verse | smooth, no tearing, no flash of full-brightness text, no dimming between slides; logo fades out as logo; lifting the logo or black by tapping an item shows only the new item fading in from under the cover, never the old verse |
| 6 | **Frame time** | During a burst of slide changes, `top -H -p $(pidof sursum-screen)` | the render thread well below one core; no visible stutter. If it does not keep up: plane alpha fallback (ADR 0032) |
| 7 | **Killed screen** | `sudo systemctl kill -s KILL sursum-kiosk` with a slide shown; also a crash: `sudo systemctl kill -s ABRT sursum-kiosk` (a single external SEGV does not kill a Rust program, which handles it for stack overflows; send SEGV twice, or ABRT) | black for well under a second, then the same slide fading in from black (kept so: a restarted screen starts black and shows its first slide like any other); the remote shows the screen connected again. The first crash after a boot or a guard restart comes back after 0.2 s of systemd's delay; repeated crashes back off (0.45 s, 1 s, 2.2 s, then 5 s) |
| 8 | **Server down** | `sudo systemctl stop sursum` with a slide shown, wait 30 s, start it | the slide stays while the server is down; back without a transition (or black if nothing is live after the restart) |
| 9 | **Screen guard** | `sudo systemctl kill -s STOP sursum-kiosk` (a hung screen: the whole process stops, its socket stays open) | after ~41 s (the server's 30 s idle timeout closes the session, then the guard's 11 s grace) the guard restarts the kiosk; the slide returns |
| 10 | **Pictures and logo** | A large JPEG poster, a WebP and the parish logo (PNG with transparency) | whole, sharp, centred, never half-drawn; logo at most 60 % of the text area |
| 11 | **Exclusion zones and calibration** | Calibrate in Ustawienia: drag a zone; compare the test card with the tablet's | the card matches the tablet; zones are black on slides; text avoids them |
| 12 | **Polish text** | A song with ąćęłńóśźż and long lines (small size) | correct glyphs, centred rows, nothing cut |
| 12a | **Characters outside the font** | A text slide with ℟ and ℣ | a hollow box in each place (logged once), the rest of the line where the preview has it |
| 13 | **Memory over time** | `ps -o rss,pss -C sursum-screen` (or `smem`) after boot, after showing the largest picture in use, before and after 2,000 slide changes, and after 8 idle hours | tens of MB, flat after the burst (WPE: 241 → 269 MB). Expect a step after a large photo (a 4000×3000 JPEG decodes to 48 MB; 78 → 125 MB on the pilot Pi), not given back once it is gone; compare the burst and idle readings with the reading after that step |
| 14 | **Boot time** | `journalctl -b -o short-monotonic \| grep -E 'drawing on the display\|connected to the server'` | screen connected well before WPE's ≈ 10.5 s after the kernel started |
| 15 | **Image size** | `ls -l` of the `.sursum-system` and `df -h /` on the device | clearly below WPE's 429 MB system |
| 16a | **No display, no presence** | `sudo systemctl stop sursum-kiosk`; take the card with a second screen that cannot reach the server (else it would count as the screen), with the unit's groups (`sudo -u` lacks `video` and `render` and cannot open the card): `sudo systemd-run --unit=screen-holder -p User=sursum-kiosk -p SupplementaryGroups="video render" /usr/lib/sursum/sursum-screen --server 127.0.0.1:1`; then `sudo systemctl start sursum-kiosk`; after a minute or two `sudo systemctl stop screen-holder` | while the card is taken: `journalctl -u sursum-kiosk` warns once that there is no display, the remote shows the screen missing, `/healthz/trial` answers 503, the guard restarts the unit (and it warns again); the TV stays black (the holder draws black without a server); after stopping the holder the kiosk draws and connects within about a second |
| 16 | **Rollback still works** | Install a system update whose screen cannot start (e.g. an image built with a broken `ExecStart`) | the trial fails and the old system comes back |

When all pass, record the measured numbers next to the earlier ones in ADR 0032.
