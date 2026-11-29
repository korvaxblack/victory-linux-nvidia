//! Everything specific to the title: its container formats, build
//! identities, and the hooks we place in its code (located by per-build
//! offsets or byte-pattern signatures). What may and may not be stored here
//! is defined in docs/asset-policy.md.

pub mod prompt_glyphs;
pub mod settings_diagram;
pub mod sgd5;

/// A specific build of the title executable we know how to run.
#[derive(Debug, Clone, Copy)]
pub struct KnownBuild {
    /// Our own label, e.g. "1.0.0 retail".
    pub label: &'static str,
    /// BLAKE3 of the original executable, hex.
    pub blake3: &'static str,
    /// Changes to its code made before it is mapped.
    pub patches: &'static [CodePatch],
    /// Changes that disarm the title's stall watchdog (`WATCHDOG`): made
    /// whatever the upscaler choice, unless `VICTORY_KEEP_WATCHDOG` is set.
    pub watchdog: &'static [CodePatch],
}

/// A change to title code: at `rva`, the bytes `expect` (a short signature
/// checked before anything is written) become `write`, our own code.
#[derive(Debug, Clone, Copy)]
pub struct CodePatch {
    /// Our name for it, as logged.
    pub name: &'static str,
    pub rva: u32,
    pub expect: &'static [u8],
    pub write: &'static [u8],
}

/// `mov eax, 6; ret`: the upscaler a Series X uses.
const UPSCALER_6: &[u8] = &[0xb8, 0x06, 0x00, 0x00, 0x00, 0xc3];

/// The title's stall watchdog: its thread ends the process on purpose when
/// the main thread has not advanced for about 30 one-second ticks, which a
/// first start that waits on pipelines, or frames of seconds under Proton,
/// can trip (Marvisak/VIctory#630). Two places do it: the handler it calls
/// (`mov dword ptr [0], imm32`) and, when the handler returns or is unset, a
/// fallback right after the call (`mov dword ptr [0], 0; int3`). The first
/// patch jumps the loop over both; the second makes the handler harmless if
/// something else calls it. From trustno1-coder/VIctory-NVIDIA afd84de1
/// (dropped from that tree when it moved to the foxhound base; kept by
/// victory-nvidia-megafork). On by default as in the collaborator's tree,
/// which disarms the same watchdog at the thread's entry instead.
const WATCHDOG: &[CodePatch] = &[
    CodePatch {
        name: "watchdog: skip the call and the fallback fault",
        rva: 0x221_5c27,
        // mov rax, [rip + disp32] (the handler pointer)
        expect: &[0x48, 0x8b, 0x05, 0x1a, 0x07, 0xfa, 0x04],
        // jmp +0x18 (to the loop's normal continuation), then NOPs
        write: &[0xeb, 0x18, 0x90, 0x90, 0x90, 0x90, 0x90],
    },
    CodePatch {
        name: "watchdog: the handler's deliberate fault",
        rva: 0x23c_f683,
        // mov dword ptr [0], imm32
        expect: &[0xc7, 0x04, 0x25, 0x00, 0x00, 0x00, 0x00, 0x21, 0xd4, 0x8b, 0x4d],
        // an eleven-byte NOP
        write: &[0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
    },
];

/// Builds we support.
pub const KNOWN_BUILDS: &[KnownBuild] = &[KnownBuild {
    label: "Xbox Series master",
    blake3: "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
    // The title picks its upscaler by console: on a Series S with the
    // FidelityFX upscaler's capability, FSR 4 (type 7), else its own
    // (type 6, as on a Series X). Both functions that make the choice
    // return 6, so a Series S runs its own render profile with its own
    // upscaler. (From fxceless/victory-fork#798, where FSR 4's frames were
    // black with `--console series-s`.) On this tree FSR 4 runs, through
    // the translator, and costs: in the prologue's cell (RTX 3090 Ti,
    // 4,300 to 4,700 draws a frame) a median of 28.5 frames a second with
    // it against 30.9 without, 88 against 38 MB a frame of title memory
    // copied for the card and 21.6 against 0.8 MB a frame copied back.
    // Not applied when the title's FidelityFX path is asked for (DLSS,
    // frame generation, `VICTORY_FSR_PATH`: `victory run` says so).
    patches: &[
        CodePatch {
            name: "upscaler choice",
            rva: 0x7e_93f0,
            expect: &[0x48, 0x83, 0xec, 0x28, 0x80, 0x3d],
            write: UPSCALER_6,
        },
        CodePatch {
            name: "upscaler choice (the per-frame copy)",
            rva: 0x540_0190,
            expect: &[0x48, 0x83, 0xec, 0x28, 0x48, 0x8b],
            write: UPSCALER_6,
        },
    ],
    watchdog: WATCHDOG,
}];

/// Looks up a build by the BLAKE3 hash of its executable.
pub fn identify(blake3_hex: &str) -> Option<&'static KnownBuild> {
    KNOWN_BUILDS
        .iter()
        .find(|b| b.blake3.eq_ignore_ascii_case(blake3_hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_builds_are_well_formed() {
        for build in KNOWN_BUILDS {
            assert_eq!(build.blake3.len(), 64);
            assert!(build.blake3.bytes().all(|b| b.is_ascii_hexdigit()));
            assert_eq!(
                identify(&build.blake3.to_uppercase()).map(|b| b.label),
                Some(build.label)
            );
            for patch in build.patches.iter().chain(build.watchdog) {
                assert!(!patch.write.is_empty(), "{}", patch.name);
                assert_eq!(patch.expect.len(), patch.write.len(), "{}", patch.name);
            }
        }
        assert!(identify("00").is_none());
    }
}
