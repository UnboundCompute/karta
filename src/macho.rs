//! The few places of a program file of macOS that change when something is added to its end.
//!
//! The system runs a file only if its signature is whole, and a signature must be the last
//! thing in the file. So what is added goes before it, into the last segment. That segment
//! and the texts in it, which end it, are made longer, as `codesign` accepts nothing behind.

const MAGIC: u32 = 0xfeed_facf;
const HEADER: usize = 32;
const SEGMENT: u32 = 0x19;
const SYMBOLS: u32 = 0x2;
const SIGNATURE: u32 = 0x1d;
const PAGE: u64 = 0x4000;

fn four(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn eight(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

fn put(b: &mut [u8], at: usize, with: &[u8]) -> Option<()> {
    b.get_mut(at..at + with.len())?.copy_from_slice(with);
    Some(())
}

pub fn is(b: &[u8]) -> bool {
    four(b, 0) == Some(MAGIC)
}

/// The commands that say what lies where: their kind and place.
fn commands(b: &[u8]) -> impl Iterator<Item = (u32, usize)> + '_ {
    let n = if is(b) { four(b, 16).unwrap_or(0) } else { 0 };
    let mut at = HEADER;
    (0..n).map_while(move |_| {
        let this = at;
        let size = four(b, at + 4).filter(|s| *s >= 8)?;
        at = at.checked_add(usize::try_from(size).ok()?)?;
        Some((four(b, this)?, this))
    })
}

/// Where the signature begins, if there is one.
pub fn signature(b: &[u8]) -> Option<usize> {
    let (_, at) = commands(b).find(|(kind, _)| *kind == SIGNATURE)?;
    usize::try_from(four(b, at + 8)?).ok()
}

/// Makes the file say that all up to its end belongs to it. `None` if it has another form.
pub fn grow(b: &mut [u8]) -> Option<()> {
    let end = b.len();
    let all: Vec<_> = commands(b).collect();
    let segment = all.iter().find(|(kind, at)| {
        *kind == SEGMENT && b.get(at + 8..at + 24) == Some(b"__LINKEDIT\0\0\0\0\0\0")
    })?;
    let symbols = all.iter().find(|(kind, _)| *kind == SYMBOLS)?;
    let from = eight(b, segment.1 + 40)?;
    let size = u64::try_from(end).ok()?.checked_sub(from)?;
    let texts = usize::try_from(four(b, symbols.1 + 16)?).ok()?;
    let texts = u32::try_from(end.checked_sub(texts)?).ok()?;
    put(b, segment.1 + 48, &size.to_le_bytes())?;
    put(
        b,
        segment.1 + 32,
        &size.next_multiple_of(PAGE).to_le_bytes(),
    )?;
    put(b, symbols.1 + 20, &texts.to_le_bytes())
}
