# Release guideline

Every release must follow this pattern so releases stay uniform. Applies to
all future releases, including the next one.

## 1. Tag

- Format: `v<major>.<minor>.<patch>` — e.g. `v0.7.0`.
- Lightweight tag on the release commit: `git tag -f v0.7.0`.
- If the release commit changes after tagging, force-move the tag and
  force-push it.
- Push `main` and the tag together: `git push origin main` then
  `git push origin v0.7.0 --force`.

## 2. Version bump

- **Patch** (`0.6.2` → `0.6.3`): fixes only, no new features.
- **Minor** (`0.6.2` → `0.7.0`): new user-visible features.
- **Major** (`0.x` → `1.0.0`): only when the behaviour is stable enough
  for a 1.0. While pre-1.0, never bump major.
- Bump `Cargo.toml`, regenerate `Cargo.lock` (the version entry), and add
  the new version's section to `docs/RELEASE.md` before committing.

## 3. Release title

- Format: `v<major>.<minor>.<patch> — <short description>` — e.g.
  `v0.7.0 — Zen and Graph views`.
- Use an em dash (`—`), not a hyphen.
- Capitalize the description; no trailing period.
- Never a bare `v0.7.0` title.

## 4. Release notes

- The release body contains **only the new version's section** from
  `docs/RELEASE.md` — never the whole file (older versions stay in the
  file, not on the release page).
- Group by **Feature**, **Fix**, and **Breaking change**.
- User-facing only: no commit hashes, no internal file or function
  names, no "refactored X". Omit anything with no user-visible effect.
- Extract the section with explicit UTF-8 read/write (no BOM) — never
  through PowerShell 5.1 `Get-Content`/`Set-Content`, which mangles
  non-ASCII characters (the em dash becomes "â€”").
- Publish with `gh release create ... --notes-file <section file>` or
  fix afterwards with `gh release edit <tag> --notes-file <section file>`.
- Verify the body afterwards via the GitHub API — it must show the
  proper `—` and no leading BOM.

## 5. Attachments

- Exactly two assets: `dist\kelv.exe` and `dist\SHA256SUMS.txt`.
- The exe is a single self-installing executable (unsigned — say so in
  the notes if relevant). No sidecar files.
- Build with `scripts\package-release.ps1` (runs tests, clippy, and the
  release build, then copies the exe and writes checksums).
- After `gh release create`, verify both assets exist and the exe's
  sha256 matches `dist\SHA256SUMS.txt`.

## 6. Order of operations

1. Build and test locally (`cargo test --locked`, clippy, release
   build) — always before pushing.
2. Bump version + add release-notes section; commit as
   `Release v<version>`.
3. Tag, push `main` and the tag.
4. `gh release create` with the two assets and the section-only notes.
5. Verify: assets, title pattern, and body encoding.
