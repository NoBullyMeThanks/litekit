pub mod manager;
pub mod ocr;
pub mod online_translator;
pub mod qwen_llama;
pub mod sherpa;
pub mod text_clean;
pub mod whisper_server;

#[cfg(test)]
mod e2e_tests {
    use std::path::PathBuf;

    use super::ocr::PpOcrV4Engine;

    #[test]
    #[ignore = "需要已下载本地 PP-OCRv4 模型到 E:\\real_time_translation\\models\\ocr\\ppocr-v4 后手动运行"]
    fn real_local_ppocr_v4_e2e() {
        let root = PathBuf::from(r"E:\real_time_translation\models");
        let ocr = PpOcrV4Engine::load(&root).expect("load PP-OCRv4 ONNX");

        let sample_img = PathBuf::from(
            r"C:\Users\83651\.gemini\antigravity\brain\29596ae2-be81-4180-a085-0c37963f509e\.user_uploaded\media_1796141116214_98e5cc3d.png",
        );
        let bytes = std::fs::read(&sample_img).expect("read sample image");
        let res = ocr.recognize_png(&bytes).expect("PP-OCRv4 recognize");
        println!(
            "[E2E] PP-OCRv4 ({} ms, {} boxes):\n{}",
            res.elapsed_ms,
            res.lines.len(),
            res.text
        );
        assert!(
            res.text.contains("零网延") || res.text.contains("零费用") || res.text.contains("断句"),
            "expected recognized Chinese text, got: {}",
            res.text
        );
    }
}
