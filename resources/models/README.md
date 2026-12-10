# Modelos

- `selfie_segmenter_landscape.onnx`: MediaPipe Selfie Segmentation (landscape), de
  Google, licencia Apache 2.0. Conversión a ONNX de
  https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape
  (`onnx/model.onnx`), con el tamaño de lote fijado a 1 (el original lo deja
  simbólico y tract no puede resolverlo; la salida es la misma). Entrada `pixel_values` [1, 3, 144, 256] RGB en 0..1; salida
  `alphas` [1, 1, 144, 256]: probabilidad de persona. Lo usa «Quitar el fondo».
