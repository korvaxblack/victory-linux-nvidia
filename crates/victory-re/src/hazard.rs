//! The hazard interpreter (`study/re-build-spec.md` §2.9; component D): over one recorded frame's commands,
//! touches, barriers and queue events, which barriers guard a real hazard and which are redundant, plus overlap
//! candidates and dead work. Pure, so it is tested without a device. (Reserved by the seam; D fills it.)
