# Security sweep, 2026-11-29: is anything malicious hidden in the tree?

**Answer: no.** Five read-only reviews of `main` at `4e980375` (the playtest build) found nothing malicious and
nothing suspicious. Each claim below was checked again in the code. A lot of code came in from many forks and
AI sessions in a short time; this is what was looked at, what was found, and what was changed (PR #40).

## What was read
| Review | What it covered |
|---|---|
| Every project change | Every merged PR #2-#39 line by line, except #1 (the upstream base) and #27 (an upstream sync), with the code other AI sessions wrote (#34, #35, #37) read closely. Ported code was compared with its source: #32 = trustno1 `f9de61c5`; #36 = Kemerd `4316d464` and Vice-Tay `1d830857`; #4 = `afd84de1`; #18 = RDNA4 `94530f03` |
| Network | Every URL, HTTP client, socket and DNS call; the run-time downloads; the title's network filter (`net.rs`); `play.sh`'s `unshare -rn`; telemetry |
| Processes, files, secrets | Every program start, every DLL load and its search path, every file write and delete outside the expected folders, registry access, reads of tokens, keys, browsers or the clipboard. Every script was read from start to end |
| Hidden payloads | Every non-text file; embedded data (`include_bytes!`, long literals, base64, XOR); memory made executable and where its bytes come from; anti-analysis tricks; every raw Linux syscall |
| Supply chain and CI | All 112 `Cargo.lock` entries, their sources and checksums, and the crates new since the base; `cargo audit`; every `build.rs`, proc macro and native build; the workflows' triggers, permissions, secrets and actions |

## What was found
**Clean:**
- **Nothing phones home.** Nothing sends logs, crash data, hardware IDs or user data anywhere; there is no update check. The console identity given to the title is constants.
- **No hidden payloads.** No encoded blobs, no executables or archives in the tree, no debugger, VM, date or host triggers, no self-deletion.
  - The one binary file is `crates/victory-formats/src/bcpack-tables.bin`, texture-format tables, used only as data by the decoder.
- **No code from a download, a blob or the network is ever run.** The title's image comes from the user's own file. Every patch of its code is source constants, checked by expected bytes or BLAKE3 before writing.
- **No reading of secrets,** no keylogging outside the game window, no clipboard, no screen capture sent anywhere, no persistence.
- **The Linux syscalls are all memory calls,** each matching its documented number: `close`, `mmap`, `munmap`, `ioctl` (userfaultfd and `PAGEMAP_SCAN`), `madvise`, `ftruncate`, `openat`, `memfd_create`, `userfaultfd`. There is no `execve`, `ptrace`, `socket`, `connect` or `clone`.
- **Dependencies are clean.** 101 crates from crates.io, all checksums present and matching the index, no git sources, no typosquats.
  - `cargo audit`: 0 vulnerabilities, 0 warnings (advisory DB of 2026-11-29; re-run here).
  - The C code bundled in `libmimalloc-sys` is byte-identical to microsoft/mimalloc v3.3.2.
- **CI is narrow.** Only `pull_request` and `push` to `main`, `contents: read`, no secrets, no `github.event.*` text in a `run:` step.

**On the Linux path, none of the risky items below run.**
- `play.sh` runs `victory.exe run` with no network (`unshare -rn`; it fails rather than runs if that cannot be set up).
- The downloads and the MFG Unlocker load belong to `victory play`, the Windows launcher.
- No third-party DLL is loaded but the ones the user puts in `DLL_DIR` (vkd3d-proton, `dxgi`, `d3dcompiler_47`).

**Risky by design (inherited, Windows side), most serious first:**
1. **MFG Unlocker,** a closed-source DLL from one person's GitHub, is loaded into the process when the user opts in (default No).
   - The download was SHA-256 pinned, but the DLL was not checked again at load.
   - **Fixed:** checked again before every load.
2. **The settings file** (`%LOCALAPPDATA%\victory\victory-settings.txt`) could name DLLs and code patches for every start: `VICTORY_MFG_UNLOCKER_DLL`, `VICTORY_DXC`, `VICTORY_DXIL`, the Streamline and FidelityFX folders, `VICTORY_TITLE_PATCH`, `VICTORY_WRITE_SITES`, `VICTORY_FILE_PATCH`.
   - **Fixed:** that file may not set them. In the environment or with `--set` they work as before.
3. **NVIDIA Streamline/DLSS was not hash-pinned,** and the load-time signature check accepts any trusted signer.
   - **Fixed for the download:** the eight files are SHA-256 pinned for v2.14.16. They were taken from NVIDIA-RTX's own release; each digest matches its embedded signature; the signer is NVIDIA Corporation, issued by DigiCert.
   - Open: the load-time check still accepts any trusted signer.
4. **`Play-VIctory.cmd` preferred a prebuilt exe beside it** (`victory-3d-rtx-pareto-residency.exe`) over this checkout's build.
   - **Fixed:** this checkout's build only.
5. **CI actions were pinned to tags,** and `actions/checkout` left the read-only token in `.git/config`.
   - **Fixed:** pinned to commit SHAs, `persist-credentials: false`.
6. **`wine-tests.sh` ran the CI-built test programs with network.**
   - **Fixed:** with no network, as `play.sh` runs the title; `NET=1` runs them with it.
7. **`cargo-xwin` 0.24.2, the newest release, has `zip` 8.6.0 in its lock** (RUSTSEC-2026-0367/-0368/-0369/-0429/-0545/-0546/-0547/-0548). It matters only on the build machine, and only given a malicious Microsoft SDK package.
   - Open: no fixed release yet. Upgrade when one appears (`linux.yml`'s `CARGO_XWIN_VERSION`).
8. **Smaller, left as they are:**
   - the downloaders run with `-ExecutionPolicy Bypass` (their text is this repository's own);
   - the DLSS prompt defaults to Yes;
   - on Windows 10 a non-interactive start fetches D3D12 unasked (pinned and Microsoft-signed);
   - a 64 KiB stub region stays RWX (`console_insn.rs`);
   - `VICTORY_WINE_MAP=1` reads `/proc/<pid>/cmdline` of visible processes to find its own;
   - the title's network filter has gaps on Windows (`iphlpapi`, COM, `CreateProcess`, WinHTTP redirects, UNC). On Linux, `unshare -rn` holds instead.

**Corrected:** `docs/asset-policy.md` said 640 KiB; the check's limit is 768 KiB (`xtask/src/policy.rs`).

**A curiosity, not a finding:** upstream commit `10862a6d` (the AMD FSR and D3D12 downloads) was authored by `trustno1-code`, not the usual `trustno1-coder`. Its pinned hashes match the vendors' files, so the content is sound.

## Again later
```
cargo install cargo-audit --locked
cargo audit
```
- Read every new `uses:` in the workflows, every new crate in `Cargo.lock`, and every new download or `LoadLibrary` with the same eye.
- Keep artifacts to `push` runs on `main`: a pull request's run uploads under the same names.
