# Synthetic OCR fixtures

These images contain no game artwork. They were drawn with Pillow and MS Gothic, without an image model.

- `menu.png`: ten Japanese menu labels, white 30-pixel type on a dark 800×600 canvas.
- `small.png`: the first six labels in dark 16-pixel type on a light 1024×768 canvas.
- `transparent.png`: white はじめから and black つづきから in 36-pixel type on transparency.
- `gray.png`: grey はじめから in 28-pixel type with large transparent margins. Fixed grey backing hid this text completely.
- `empty.png`: a fully transparent 1024×1024 canvas.

The model test in `textfind.rs` checks the expected words and box coordinates. Regenerate with a font that contains
Japanese glyphs; changing the font can change the OCR output.
