# Text finder models

The models GameTL's local text finder runs (`engine/src/pictures/textfind.rs`), so finding text in pictures needs no download and
nothing leaves the computer. They ship next to the engine in a folder named `ocr_models`.

- `PP-OCRv6_medium_det.onnx` and `PP-OCRv6_medium_rec.onnx`: [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR)'s
  PP-OCRv6 medium detector and recogniser (Apache-2.0), as the official ONNX files from
  `PaddlePaddle/PP-OCRv6_medium_det_onnx` and `PaddlePaddle/PP-OCRv6_medium_rec_onnx` on Hugging Face. Unchanged.
- `PP-OCRv6_medium_rec_keys.txt`: the recogniser's characters, one a line, taken from that repository's `inference.yml`
  (`PostProcess.character_dict`). The official ONNX file does not carry them.
- `ch_ppocr_mobile_v2.0_cls_mobile.onnx`: the text direction model, from the [RapidOCR](https://github.com/RapidAI/RapidOCR)
  3.9.2 package (Apache-2.0). Unchanged.
