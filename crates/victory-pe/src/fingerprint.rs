//! Function fingerprints from an image's exception table (`.pdata`), for the reverse-engineering harness
//! (`study/re-build-spec.md` §2.10, component F): each function's start and length, and a hash of its bytes with
//! the address-dependent fields masked, so the same function is found again in another build without storing any
//! of its bytes. Output is local only. (Reserved by the seam; F fills it.)

/// One function of the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FunctionPrint {
    /// Its start, as an offset into the image.
    pub offset: u32,
    /// Its length in bytes.
    pub length: u32,
    /// The first 16 bytes of the BLAKE3 hash of its masked bytes.
    pub hash: [u8; 16],
}

/// The fingerprints of every function the image's exception table names. (Seam: F fills it.)
pub fn fingerprints(image: &[u8]) -> Result<Vec<FunctionPrint>, crate::PeError> {
    let _ = image;
    Ok(Vec::new())
}
