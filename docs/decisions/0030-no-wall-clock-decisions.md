# 0030 — Nothing depends on the wall clock being right

Status: Accepted (2026-11-29)

## Context
The church devices have no reliable time source: the Pi 5 has no RTC battery and a church may have
no network time, so the clock at boot is often months off and, after a power cut, can be behind
where it was before (see `image/…/etc/e2fsck.conf`). ADR 0003 and ADR 0025 already kept the clock
out of the restart policy and the version order. The code review of 2026-11-29 found what still
used it: the rotating database backups were named and sorted by Unix time (after a clock step back
pruning removed the newest copies and a damaged database could come back from an older one; two
backups with the same label in one second replaced each other), and the picture clean-up and the
removal of interrupted temporary files judged age by file dates.

## Decision
Ordering, expiry and every other decision use a counter, the order of rows, or the monotonic clock
(`Instant`), never the wall clock (`SystemTime`, SQLite's `datetime('now')`, a browser's `Date`). A
date may still be recorded and shown; a wrong one only reads wrong.

- Backups in `backups/` are named `sursum-{sequence}-{label}.db`; the sequence is one above the
  newest backup's and only the sequence orders them. A hard link files the finished copy, so two
  writers at once never replace each other's backup (two with different labels may share a
  number and are ordered by name). Names from earlier builds (a Unix time in the same
  place) count as older than every new backup; nothing is migrated (no users yet).
- Temporary files of interrupted backups and picture uploads are removed when the server starts,
  before it writes anything, whatever their date.
- A picture upload (also a picture in a merged library file, and every picture of a device
  backup staged for restoring, which its database only uses after the restart) is "fresh" (kept
  by the clean-up although nothing uses it yet, ADR 0018) for 10 minutes after this server
  received it, by the monotonic clock; it is recorded before its file appears, and a restart
  forgets it.
- Paired devices are listed in the order they were paired (row order), not by their pairing date.
- Already so: sets are listed in the order the device came to know them (row order), versions by
  ancestry (ADR 0025), the restart policy by boot id (ADR 0003), PIN lockouts, WebSocket
  timeouts, the screen guard and the system update's trial by the monotonic clock.

## Consequences
- What is only shown may be wrong on a device with a wrong clock: the date a remote was paired,
  the date in a device backup's summary, the date in a downloaded backup's file name (the
  tablet's clock), and the times in the names of set-aside databases in `corrupt/` and
  `rolled-back/` (which also carry a random part, so a repeated time never replaces a file).
- New code that stores or compares a time must say which clock it uses; tests inject the time or
  the sequence instead of sleeping.
