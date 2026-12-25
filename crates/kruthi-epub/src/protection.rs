//! Copy protection (DRM) detection from `META-INF/encryption.xml`.

use std::io::{Read, Seek};

use crate::container::{resolve_relative_path, EpubContainer};
use crate::error::EpubError;
use crate::opf::OpfPackage;
use crate::text::with_xml;

const ENCRYPTION_PATH: &str = "META-INF/encryption.xml";

/// Font obfuscation schemes. They hide fonts only, so the book remains readable.
const FONT_OBFUSCATION: [&str; 2] = [
    "http://www.idpf.org/2008/embedding",
    "http://ns.adobe.com/pdf/enc#RC",
];

/// Fail with [`EpubError::DrmProtected`] if any chapter is encrypted.
///
/// Encrypted chapters decode to random characters, so opening such a book would
/// show and index garbage. Encrypted non-chapter files only produce a warning.
pub fn check_protection<R: Read + Seek>(
    container: &EpubContainer<R>,
    opf: &OpfPackage,
    warnings: &mut Vec<String>,
) -> Result<(), EpubError> {
    if !container.has_entry(ENCRYPTION_PATH) {
        return Ok(());
    }
    let encrypted = container
        .read_text(ENCRYPTION_PATH)
        .and_then(|xml| with_xml(ENCRYPTION_PATH, &xml, |doc| Ok(encrypted_paths(doc))));
    let encrypted = match encrypted {
        Ok(parsed) => parsed.value,
        Err(err) => {
            warnings.push(format!("could not read the encryption list: {err}"));
            return Ok(());
        }
    };
    if encrypted
        .iter()
        .any(|path| opf.spine_index_for_href(path).is_some())
    {
        return Err(EpubError::DrmProtected);
    }
    if !encrypted.is_empty() {
        warnings.push(format!(
            "{} encrypted file(s) cannot be shown",
            encrypted.len()
        ));
    }
    Ok(())
}

fn encrypted_paths(doc: &roxmltree::Document<'_>) -> Vec<String> {
    doc.descendants()
        .filter(|n| n.tag_name().name() == "EncryptedData")
        .filter_map(|data| {
            // Only the direct child describes the file; `KeyInfo` may hold others.
            let algorithm = data
                .children()
                .find(|n| n.tag_name().name() == "EncryptionMethod")
                .and_then(|n| n.attribute("Algorithm"))
                .unwrap_or("");
            if FONT_OBFUSCATION.contains(&algorithm.trim()) {
                return None;
            }
            let uri = data
                .descendants()
                .find(|n| n.tag_name().name() == "CipherReference")?
                .attribute("URI")?;
            resolve_relative_path("", uri.trim()).ok()
        })
        .collect()
}
