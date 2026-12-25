//! Books set with real fonts, through the engine.

use kruthi_core::{EpubVersion, FontFamily, FontId, FontSet, KruthiEngine, Viewport};

#[test]
fn pages_have_glyphs_only_with_fonts() {
    let path = std::env::temp_dir().join(format!("kruthi-fonts-{}.epub", std::process::id()));
    std::fs::write(&path, kruthi_core::generate_sample_epub(EpubVersion::V3).unwrap()).unwrap();
    let font = include_bytes!("../../kruthi-layout/tests/fonts/EBGaramond-Latin.ttf");
    let mut fonts = FontSet::new();
    fonts.add(font.to_vec(), 0, FontFamily::Serif).unwrap();

    let view = Viewport::default();
    let glyphs = |engine: KruthiEngine| {
        let mut engine = engine;
        let id = engine.open_book(path.to_str().unwrap()).unwrap().book_id;
        assert!(engine.page_glyphs(&id, 0, 9_999, view).is_err());
        let runs = engine.page_glyphs(&id, 0, 0, view).unwrap();
        let items = engine.get_page(&id, 0, 0, view).unwrap().items.len();
        assert!(runs.iter().all(|r| (r.item_index as usize) < items));
        for run in &runs {
            assert_eq!(engine.font_face(run.font).unwrap().file, 0);
        }
        assert!(engine.font_face(FontId(99)).is_none());
        runs.iter().map(|r| r.glyphs.len()).sum::<usize>()
    };
    assert_eq!(glyphs(KruthiEngine::open_in_memory().unwrap()), 0);
    assert!(glyphs(KruthiEngine::open_in_memory().unwrap().with_fonts(fonts)) > 20);
    std::fs::remove_file(&path).unwrap();
}
