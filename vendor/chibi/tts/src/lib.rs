//! ChibiTTS.synthesize for one utterance. The weights stay as the GGUF file stores them: float32 is read in place, and
//! float16, int8 and int4 matrices are expanded sixteen outputs at a time where a product uses them.
pub mod config;
mod fastmath;
mod fft;
pub mod layout;
pub mod model;
mod ops;
mod signal;
