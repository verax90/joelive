//! Constantes de los frameworks (`extern static`) como funciones seguras.
//!
//! Leer un `extern static` es `unsafe` porque Rust no puede verificar su tipo
//! ni que nadie lo modifique. Estas constantes las exporta el framework, las
//! inicializa el cargador dinámico antes de `main` y son inmutables durante
//! toda la vida del proceso, con el tipo declarado por `objc2`.

#![allow(non_snake_case)]

use objc2_app_kit::{NSFontDescriptorSystemDesign, NSFontWeight};
use objc2_core_foundation::{CFRetained, CFRunLoopMode, CFString};

macro_rules! statics {
    ($($krate:ident :: $name:ident : $ty:ty;)*) => {$(
        #[inline]
        pub fn $name() -> $ty {
            // SAFETY: constante inmutable del framework, válida durante todo el proceso.
            unsafe { $krate::$name }
        }
    )*};
}

/// `kVTCompressionPropertyKey_MaximumRealTimeFrameRate` (macOS 15), por su valor
/// y no como símbolo: con el símbolo la app no llegaría ni a arrancar en macOS 14,
/// donde tiene que poder avisar de que necesita macOS 15 (ver `src/requirements.rs`).
pub fn kVTCompressionPropertyKey_MaximumRealTimeFrameRate() -> CFRetained<CFString> {
    CFString::from_static_str("MaximumRealTimeFrameRate")
}

statics! {
    // CoreFoundation: modos del run loop.
    objc2_core_foundation::kCFRunLoopCommonModes: Option<&'static CFRunLoopMode>;

    // CoreGraphics: espacios de color y matriz YCbCr de ScreenCaptureKit.
    objc2_core_graphics::kCGColorSpaceSRGB: &'static CFString;
    objc2_core_graphics::kCGColorSpaceExtendedLinearSRGB: &'static CFString;
    objc2_core_graphics::kCGDisplayStreamYCbCrMatrix_ITU_R_709_2: &'static CFString;

    // CoreMedia: adjuntos de las muestras.
    objc2_core_media::kCMSampleAttachmentKey_NotSync: &'static CFString;

    // CoreVideo: espacio de color de los buffers.
    objc2_core_video::kCVImageBufferColorPrimariesKey: &'static CFString;
    objc2_core_video::kCVImageBufferColorPrimaries_ITU_R_709_2: &'static CFString;
    objc2_core_video::kCVImageBufferColorPrimaries_P3_D65: &'static CFString;
    objc2_core_video::kCVImageBufferTransferFunctionKey: &'static CFString;
    objc2_core_video::kCVImageBufferTransferFunction_ITU_R_709_2: &'static CFString;
    objc2_core_video::kCVImageBufferTransferFunction_sRGB: &'static CFString;
    objc2_core_video::kCVImageBufferYCbCrMatrixKey: &'static CFString;
    objc2_core_video::kCVImageBufferYCbCrMatrix_ITU_R_601_4: &'static CFString;
    objc2_core_video::kCVImageBufferYCbCrMatrix_ITU_R_709_2: &'static CFString;

    // CoreVideo: atributos de los buffers y de sus texturas Metal.
    objc2_core_video::kCVPixelBufferHeightKey: &'static CFString;
    objc2_core_video::kCVPixelBufferIOSurfacePropertiesKey: &'static CFString;
    objc2_core_video::kCVPixelBufferMetalCompatibilityKey: &'static CFString;
    objc2_core_video::kCVPixelBufferPixelFormatTypeKey: &'static CFString;
    objc2_core_video::kCVPixelBufferWidthKey: &'static CFString;
    objc2_core_video::kCVMetalTextureUsage: &'static CFString;

    // VideoToolbox: especificación del codificador.
    objc2_video_toolbox::kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: &'static CFString;
    objc2_video_toolbox::kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: &'static CFString;

    // VideoToolbox: propiedades de la sesión.
    objc2_video_toolbox::kVTCompressionPropertyKey_AllowFrameReordering: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_AverageBitRate: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_ColorPrimaries: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_ConstantBitRate: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_DataRateLimits: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_ExpectedFrameRate: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_H264EntropyMode: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_MaxKeyFrameInterval: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_MaximizePowerEfficiency: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_ProfileLevel: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_Quality: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_RealTime: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_TransferFunction: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder: &'static CFString;
    objc2_video_toolbox::kVTCompressionPropertyKey_YCbCrMatrix: &'static CFString;
    objc2_video_toolbox::kVTEncodeFrameOptionKey_ForceKeyFrame: &'static CFString;
    objc2_video_toolbox::kVTH264EntropyMode_CABAC: &'static CFString;
    objc2_video_toolbox::kVTProfileLevel_H264_Baseline_AutoLevel: &'static CFString;
    objc2_video_toolbox::kVTProfileLevel_H264_High_AutoLevel: &'static CFString;
    objc2_video_toolbox::kVTProfileLevel_H264_Main_AutoLevel: &'static CFString;
    objc2_video_toolbox::kVTProfileLevel_HEVC_Main_AutoLevel: &'static CFString;

    // AppKit: pesos y diseños de fuente.
    objc2_app_kit::NSFontWeightRegular: NSFontWeight;
    objc2_app_kit::NSFontWeightMedium: NSFontWeight;
    objc2_app_kit::NSFontWeightSemibold: NSFontWeight;
    objc2_app_kit::NSFontWeightBold: NSFontWeight;
    objc2_app_kit::NSFontWeightBlack: NSFontWeight;
    objc2_app_kit::NSFontDescriptorSystemDesignMonospaced: &'static NSFontDescriptorSystemDesign;
    objc2_app_kit::NSFontDescriptorSystemDesignRounded: &'static NSFontDescriptorSystemDesign;
    objc2_app_kit::NSFontDescriptorSystemDesignSerif: &'static NSFontDescriptorSystemDesign;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_keys_match_the_framework() {
        // SAFETY: constante inmutable del framework, válida durante todo el proceso.
        let exported = unsafe { objc2_video_toolbox::kVTCompressionPropertyKey_MaximumRealTimeFrameRate };
        assert_eq!(kVTCompressionPropertyKey_MaximumRealTimeFrameRate().to_string(), exported.to_string());
    }
}
