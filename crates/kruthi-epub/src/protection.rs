//! Copy protection (DRM) detection from `META-INF/encryption.xml`.

use std::collections::HashSet;
use std::io::{Read, Seek};

use crate::container::{resolve_relative_path, EpubContainer};
use crate::error::EpubError;
use crate::opf::OpfPackage;
use crate::text::with_xml;
use crate::warnings::Warnings;

const ENCRYPTION_PATH: &str = "META-INF/encryption.xml";

/// Font obfuscation schemes. They hide fonts only, so the book remains readable.
const FONT_OBFUSCATION: [&str; 2] = [
    "http://www.idpf.org/2008/embedding",
    "http://ns.adobe.com/pdf/enc#RC",
];

/// List the archive paths of encrypted files, leaving out obfuscated fonts.
pub fn encrypted_files<R: Read + Seek>(
    container: &EpubContainer<R>,
    warnings: &mut Warnings,
) -> Vec<String> {
    if !container.has_entry(ENCRYPTION_PATH) {
        return Vec::new();
    }
    let encrypted = container
        .read_text(ENCRYPTION_PATH)
        .and_then(|xml| with_xml(ENCRYPTION_PATH, &xml, |doc| Ok(encrypted_paths(doc))));
    match encrypted {
        Ok(parsed) => parsed.value,
        Err(err) => {
            warnings.push(&format!("could not read the encryption list: {err}"));
            Vec::new()
        }
    }
}

/// Fail with [`EpubError::DrmProtected`] if any chapter is encrypted.
///
/// Encrypted chapters decode to random characters, so opening such a book would
/// show and index garbage. Encrypted non-chapter files only produce a warning.
pub fn check_chapters<R: Read + Seek>(
    container: &EpubContainer<R>,
    encrypted: &[String],
    opf: &OpfPackage,
    warnings: &mut Warnings,
) -> Result<(), EpubError> {
    // Looked up in sets, because both lists can be long.
    let paths: HashSet<&str> = encrypted.iter().map(String::as_str).collect();
    let entry = |path: &str| container.resolve_entry_index(path).ok();
    let entries: HashSet<usize> = paths.iter().filter_map(|path| entry(path)).collect();
    let is_encrypted = |path: &str| {
        paths.contains(path) || entry(path).is_some_and(|index| entries.contains(&index))
    };
    if !paths.is_empty() && opf.spine.iter().any(|item| is_encrypted(&item.href)) {
        return Err(EpubError::DrmProtected);
    }
    for item in opf.spine.iter().filter(|item| entry(&item.href).is_none()) {
        warnings.push(&format!("chapter '{}' is missing from the file", item.idref));
    }
    if !encrypted.is_empty() {
        warnings.push(&format!("{} encrypted file(s) cannot be shown", encrypted.len()));
    }
    Ok(())
}

/// Whether `path` names an encrypted file, found the same way as when reading it so
/// that differences in case or encoding cannot hide the encryption.
pub fn is_encrypted<R: Read + Seek>(
    container: &EpubContainer<R>,
    encrypted: &[String],
    path: &str,
) -> bool {
    if encrypted.is_empty() {
        return false;
    }
    let entry = container.resolve_entry_index(path).ok();
    encrypted.iter().any(|other| {
        other == path || (entry.is_some() && container.resolve_entry_index(other).ok() == entry)
    })
}

fn encrypted_paths(doc: &roxmltree::Document<'_>) -> Vec<String> {
    doc.descendants()
        .filter(|n| n.tag_name().name() == "EncryptedData")
        .filter_map(|data| {
            // Look at direct children only: `KeyInfo` may describe an encrypted key,
            // with a method and a reference of its own.
            let algorithm = child(data, "EncryptionMethod")
                .and_then(|n| n.attribute("Algorithm"))
                .unwrap_or("");
            if FONT_OBFUSCATION.contains(&algorithm.trim()) {
                return None;
            }
            let reference = child(child(data, "CipherData")?, "CipherReference")?;
            resolve_relative_path("", reference.attribute("URI")?.trim()).ok()
        })
        .collect()
}

fn child<'a, 'i>(node: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    node.children().find(|n| n.tag_name().name() == name)
}
