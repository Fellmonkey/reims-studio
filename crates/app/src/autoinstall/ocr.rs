//! The OCR seam: text recognition over a captured frame.
//!
//! Phase 1 (recovery-only MVP) ships no engine — [`NoneEngine`] reports
//! "no OCR" for every frame and the runner never depends on text. The
//! trait is the phase-2 entry point (reading the Setup Assistant and the
//! installer UI), kept now so the runner's shape does not change when a
//! real engine lands behind it.

use crate::screen::RgbaFrame;

/// Recognizes text in one captured frame.
pub(crate) trait OcrEngine: Send + Sync {
    /// The text found in `frame`, or `None` when the engine read nothing
    /// (or, for [`NoneEngine`], always).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "phase 2 OCR seam: the MVP runner reads no text yet; exercised by the NoneEngine tests"
        )
    )]
    fn recognize(&self, frame: &RgbaFrame) -> Option<String>;

    /// Short engine name for status lines (`"none"` until phase 2).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "phase 2 OCR seam: no status line names an engine until phase 2; exercised by the NoneEngine tests"
        )
    )]
    fn name(&self) -> &'static str;
}

/// The phase-1 engine: no OCR available.
#[derive(Debug, Default)]
pub(crate) struct NoneEngine;

impl OcrEngine for NoneEngine {
    fn recognize(&self, _frame: &RgbaFrame) -> Option<String> {
        None
    }

    fn name(&self) -> &'static str {
        "none"
    }
}

#[cfg(test)]
mod tests {
    use super::{NoneEngine, OcrEngine};
    use crate::screen::RgbaFrame;

    #[test]
    fn none_engine_reports_no_ocr() {
        let frame = RgbaFrame {
            width: 1,
            height: 1,
            pixels: vec![0, 0, 0, 255],
        };
        let engine = NoneEngine;
        assert_eq!(engine.name(), "none");
        assert_eq!(engine.recognize(&frame), None);
    }
}
