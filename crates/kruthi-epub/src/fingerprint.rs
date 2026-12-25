//! Content fingerprints: the same book gives the same value wherever its file lives.

use std::io::{Read, Seek};

use uuid::Uuid;

use crate::container::EpubContainer;
use crate::opf::OpfPackage;

/// Namespace for fingerprints. Changing it would give every book a new identity.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b72_7574_6869_4b4e_9c41_3f0a_5d2e_71b8);

/// Fingerprint the book's chapters, images, styles, and fonts.
///
/// Uses the checksums already stored in the ZIP directory, so no file is
/// decompressed. File names, metadata, contents lists, and the cover image are left
/// out because library tools rewrite them without changing the book.
pub fn content_fingerprint<R: Read + Seek>(
    container: &EpubContainer<R>,
    opf: &OpfPackage,
) -> String {
    // The spine length keeps chapters apart from the other files that follow them.
    let mut input: Vec<u8> = (opf.spine.len() as u64).to_le_bytes().to_vec();
    let mut found = false;
    let mut add = |checksum: Option<(u32, u64)>| {
        found |= checksum.is_some();
        input.push(u8::from(checksum.is_some()));
        let (crc, size) = checksum.unwrap_or_default();
        input.extend_from_slice(&crc.to_le_bytes());
        input.extend_from_slice(&size.to_le_bytes());
    };

    for item in &opf.spine {
        let is_contents_list = opf.nav_href.as_ref() == Some(&item.href);
        add(container.checksum(&item.href).filter(|_| !is_contents_list));
    }
    let mut others: Vec<(u32, u64)> = opf
        .manifest
        .values()
        .filter(|item| {
            opf.spine_index_for_href(&item.href).is_none()
                && opf.ncx_id.as_ref() != Some(&item.id)
                && !item
                    .media_type
                    .eq_ignore_ascii_case("application/x-dtbncx+xml")
                && opf.nav_href.as_ref() != Some(&item.href)
                && opf.metadata.cover_href.as_ref() != Some(&item.href)
        })
        .filter_map(|item| container.checksum(&item.href))
        .collect();
    // The manifest is unordered, and its order does not matter to a reader.
    others.sort_unstable();
    others.into_iter().for_each(|checksum| add(Some(checksum)));

    if !found {
        // Books with no readable content must not all look alike.
        let meta = &opf.metadata;
        let identifier = meta.identifier.as_deref().unwrap_or("");
        let names = [meta.title.as_str(), identifier]
            .into_iter()
            .chain(meta.authors.iter().map(String::as_str));
        for name in names {
            input.extend_from_slice(name.as_bytes());
            input.push(0);
        }
    }
    Uuid::new_v5(&NAMESPACE, &input).to_string()
}
