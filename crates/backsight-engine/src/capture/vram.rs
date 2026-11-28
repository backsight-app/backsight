//! The graphics card a model on this PC runs on, and how much of its own memory every program uses
//! right now (a running game too): DXGI names the card and its memory, the "GPU Adapter Memory"
//! performance counter says what is in use (DXGI's `QueryVideoMemoryInfo` counts only this
//! process). See platform-notes.md.

use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Performance::*;
use windows::core::w;

/// One graphics card with memory of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    pub vendor_id: u32,
    /// Its own memory in bytes (`DedicatedVideoMemory`).
    pub total: u64,
    /// The adapter's LUID (high, low): the counter's instances are named by it.
    luid: (i32, u32),
}

/// The card with the most memory of its own: the one Ollama uses (a laptop's NVIDIA card, not the
/// processor's graphics, whose own memory is small or none). `None` without one.
pub fn biggest() -> Option<Card> {
    // SAFETY: plain factory creation.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let mut best: Option<Card> = None;
    for i in 0.. {
        // SAFETY: COM call on a live factory; fails once `i` passes the last adapter.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else { break };
        // SAFETY: COM call on a live adapter.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || desc.DedicatedVideoMemory == 0 {
            continue;
        }
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let card = Card {
            name: String::from_utf16_lossy(&desc.Description[..len]),
            vendor_id: desc.VendorId,
            total: desc.DedicatedVideoMemory as u64,
            luid: (desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart),
        };
        if best.as_ref().is_none_or(|b| card.total > b.total) {
            best = Some(card);
        }
    }
    best
}

/// Bytes of `card`'s own memory every program uses now. `None` when Windows won't say (the
/// counter is from Windows 10 1709 and a WDDM 2 driver on).
pub fn in_use(card: &Card) -> Option<u64> {
    let mut query = PDH_HQUERY::default();
    // SAFETY: `query` outlives the call; no data source (the live counters).
    if unsafe { PdhOpenQueryW(None, 0, &mut query) } != 0 {
        return None;
    }
    let items = read(query);
    // SAFETY: the query opened above, closed once.
    unsafe { PdhCloseQuery(query) };
    in_use_of(&items?, card.luid)
}

/// Every instance of the dedicated-usage counter, as (name, bytes).
fn read(query: PDH_HQUERY) -> Option<Vec<(String, i64)>> {
    let mut counter = PDH_HCOUNTER::default();
    // SAFETY: a live query; the English path works on every Windows language.
    let added =
        unsafe { PdhAddEnglishCounterW(query, w!("\\GPU Adapter Memory(*)\\Dedicated Usage"), 0, &mut counter) };
    // SAFETY: a live query. A byte count, not a rate: one collect is enough.
    if added != 0 || unsafe { PdhCollectQueryData(query) } != 0 {
        return None;
    }
    let (mut bytes, mut count) = (0u32, 0u32);
    // SAFETY: a size query (no buffer): PDH says how many bytes it needs.
    let sized = unsafe { PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut bytes, &mut count, None) };
    if sized != PDH_MORE_DATA || bytes == 0 {
        return None;
    }
    // The items, then the names they point to, in one buffer of `bytes` (rounded up to whole items).
    let item = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let mut buffer = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (bytes as usize).div_ceil(item)];
    // SAFETY: `buffer` holds at least `bytes` bytes, aligned for the items.
    let filled = unsafe {
        PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut bytes, &mut count, Some(buffer.as_mut_ptr()))
    };
    if filled != 0 {
        return None;
    }
    let items = buffer
        .iter()
        .take(count as usize)
        .filter(|i| matches!(i.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA))
        // SAFETY: each name points into `buffer`, a NUL-terminated string PDH wrote; the value is
        // the `largeValue` asked for with PDH_FMT_LARGE.
        .filter_map(|i| unsafe { Some((i.szName.to_string().ok()?, i.FmtValue.Anonymous.largeValue)) })
        .collect();
    Some(items)
}

/// The bytes in use on the adapter `luid` (high, low) among the counter's instances, named like
/// `luid_0x00000000_0x0000D1F2_phys_0` (one per part of the card; summed).
fn in_use_of(items: &[(String, i64)], luid: (i32, u32)) -> Option<u64> {
    let name = format!("luid_0x{:08x}_0x{:08x}_", luid.0 as u32, luid.1);
    let mine: Vec<u64> = items
        .iter()
        .filter(|(n, _)| n.to_ascii_lowercase().starts_with(&name))
        .map(|(_, b)| (*b).max(0) as u64)
        .collect();
    (!mine.is_empty()).then(|| mine.iter().sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_in_use_is_found_by_its_luid() {
        let items = [
            ("luid_0x00000000_0x0000D1F2_phys_0".to_owned(), 1_500_000_000),
            ("luid_0x00000000_0x0000D1F2_phys_1".to_owned(), 10),
            ("luid_0x00000000_0x0000A001_phys_0".to_owned(), 7),
            ("luid_0x00000000_0x0000D1F20_phys_0".to_owned(), 99),
        ];
        assert_eq!(in_use_of(&items, (0, 0xD1F2)), Some(1_500_000_010));
        assert_eq!(in_use_of(&items, (0, 0xA001)), Some(7));
        assert_eq!(in_use_of(&items, (1, 0xD1F2)), None);
        assert_eq!(in_use_of(&[("luid_0xffffffff_0x00000001_phys_0".into(), -5)], (-1, 1)), Some(0));
    }

    /// On a PC with a graphics card: it is found and what is in use is below its memory.
    #[test]
    fn this_pcs_card_reads_sensibly() {
        let Some(card) = biggest() else {
            eprintln!("SKIPPED: no graphics card with memory of its own on this PC, so nothing was checked");
            return;
        };
        assert!(card.total > 0, "{card:?}");
        let used = in_use(&card);
        eprintln!("{} : {} MB, {:?} MB in use", card.name, card.total >> 20, used.map(|u| u >> 20));
        if let Some(used) = used {
            assert!(used <= card.total * 2, "{used} of {card:?}");
        }
    }
}
