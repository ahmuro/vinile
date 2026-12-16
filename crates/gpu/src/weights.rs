//! Fill the networks with the weights of the model files Vinile downloaded and verified
//! (`discogs-effnet-bsdynamic-1.onnx`, `discogs-maest-30s-pw-2.onnx`), read-only. The models
//! are a download under their own licence, so they are not part of this program.

use std::path::Path;

use burn::prelude::*;
use burn::store::ModuleSnapshot;
use burn::store::burn_pack::{Bytes, DType, Tensor as PackTensor};
use tract_onnx::prelude::Framework;

use tract_onnx::pb::TensorProto;

use crate::{effnet, maest};

/// Each of EffNet's parameters: its path in [`effnet::Model`], the ONNX tensor it comes
/// from, and whether it is stored transposed there (Gemm's `B` with `transB = 1`; burn's
/// `Linear` keeps `[in, out]`). Made by matching every tensor of a burn-onnx conversion of the
/// same file against the initializers byte for byte (all 164 matched, none left over).
const WEIGHTS: &[(&str, &str, bool)] = &[
    ("submodule1.conv2d1.bias", "653", false),
    ("submodule1.conv2d1.weight", "652", false),
    ("submodule1.conv2d10.bias", "668", false),
    ("submodule1.conv2d10.weight", "667", false),
    ("submodule1.conv2d11.bias", "671", false),
    ("submodule1.conv2d11.weight", "670", false),
    ("submodule1.conv2d12.bias", "674", false),
    ("submodule1.conv2d12.weight", "673", false),
    ("submodule1.conv2d13.bias", "0.model.features.2.1.block.2.fc1.bias", false),
    ("submodule1.conv2d13.weight", "0.model.features.2.1.block.2.fc1.weight", false),
    ("submodule1.conv2d14.bias", "0.model.features.2.1.block.2.fc2.bias", false),
    ("submodule1.conv2d14.weight", "0.model.features.2.1.block.2.fc2.weight", false),
    ("submodule1.conv2d15.bias", "677", false),
    ("submodule1.conv2d15.weight", "676", false),
    ("submodule1.conv2d16.bias", "680", false),
    ("submodule1.conv2d16.weight", "679", false),
    ("submodule1.conv2d17.bias", "683", false),
    ("submodule1.conv2d17.weight", "682", false),
    ("submodule1.conv2d18.bias", "0.model.features.3.0.block.2.fc1.bias", false),
    ("submodule1.conv2d18.weight", "0.model.features.3.0.block.2.fc1.weight", false),
    ("submodule1.conv2d19.bias", "0.model.features.3.0.block.2.fc2.bias", false),
    ("submodule1.conv2d19.weight", "0.model.features.3.0.block.2.fc2.weight", false),
    ("submodule1.conv2d2.bias", "656", false),
    ("submodule1.conv2d2.weight", "655", false),
    ("submodule1.conv2d20.bias", "686", false),
    ("submodule1.conv2d20.weight", "685", false),
    ("submodule1.conv2d21.bias", "689", false),
    ("submodule1.conv2d21.weight", "688", false),
    ("submodule1.conv2d22.bias", "692", false),
    ("submodule1.conv2d22.weight", "691", false),
    ("submodule1.conv2d23.bias", "0.model.features.3.1.block.2.fc1.bias", false),
    ("submodule1.conv2d23.weight", "0.model.features.3.1.block.2.fc1.weight", false),
    ("submodule1.conv2d24.bias", "0.model.features.3.1.block.2.fc2.bias", false),
    ("submodule1.conv2d24.weight", "0.model.features.3.1.block.2.fc2.weight", false),
    ("submodule1.conv2d25.bias", "695", false),
    ("submodule1.conv2d25.weight", "694", false),
    ("submodule1.conv2d3.bias", "0.model.features.1.0.block.1.fc1.bias", false),
    ("submodule1.conv2d3.weight", "0.model.features.1.0.block.1.fc1.weight", false),
    ("submodule1.conv2d4.bias", "0.model.features.1.0.block.1.fc2.bias", false),
    ("submodule1.conv2d4.weight", "0.model.features.1.0.block.1.fc2.weight", false),
    ("submodule1.conv2d5.bias", "659", false),
    ("submodule1.conv2d5.weight", "658", false),
    ("submodule1.conv2d6.bias", "662", false),
    ("submodule1.conv2d6.weight", "661", false),
    ("submodule1.conv2d7.bias", "665", false),
    ("submodule1.conv2d7.weight", "664", false),
    ("submodule1.conv2d8.bias", "0.model.features.2.0.block.2.fc1.bias", false),
    ("submodule1.conv2d8.weight", "0.model.features.2.0.block.2.fc1.weight", false),
    ("submodule1.conv2d9.bias", "0.model.features.2.0.block.2.fc2.bias", false),
    ("submodule1.conv2d9.weight", "0.model.features.2.0.block.2.fc2.weight", false),
    ("submodule2.conv2d26.bias", "698", false),
    ("submodule2.conv2d26.weight", "697", false),
    ("submodule2.conv2d27.bias", "701", false),
    ("submodule2.conv2d27.weight", "700", false),
    ("submodule2.conv2d28.bias", "0.model.features.4.0.block.2.fc1.bias", false),
    ("submodule2.conv2d28.weight", "0.model.features.4.0.block.2.fc1.weight", false),
    ("submodule2.conv2d29.bias", "0.model.features.4.0.block.2.fc2.bias", false),
    ("submodule2.conv2d29.weight", "0.model.features.4.0.block.2.fc2.weight", false),
    ("submodule2.conv2d30.bias", "704", false),
    ("submodule2.conv2d30.weight", "703", false),
    ("submodule2.conv2d31.bias", "707", false),
    ("submodule2.conv2d31.weight", "706", false),
    ("submodule2.conv2d32.bias", "710", false),
    ("submodule2.conv2d32.weight", "709", false),
    ("submodule2.conv2d33.bias", "0.model.features.4.1.block.2.fc1.bias", false),
    ("submodule2.conv2d33.weight", "0.model.features.4.1.block.2.fc1.weight", false),
    ("submodule2.conv2d34.bias", "0.model.features.4.1.block.2.fc2.bias", false),
    ("submodule2.conv2d34.weight", "0.model.features.4.1.block.2.fc2.weight", false),
    ("submodule2.conv2d35.bias", "713", false),
    ("submodule2.conv2d35.weight", "712", false),
    ("submodule2.conv2d36.bias", "716", false),
    ("submodule2.conv2d36.weight", "715", false),
    ("submodule2.conv2d37.bias", "719", false),
    ("submodule2.conv2d37.weight", "718", false),
    ("submodule2.conv2d38.bias", "0.model.features.4.2.block.2.fc1.bias", false),
    ("submodule2.conv2d38.weight", "0.model.features.4.2.block.2.fc1.weight", false),
    ("submodule2.conv2d39.bias", "0.model.features.4.2.block.2.fc2.bias", false),
    ("submodule2.conv2d39.weight", "0.model.features.4.2.block.2.fc2.weight", false),
    ("submodule2.conv2d40.bias", "722", false),
    ("submodule2.conv2d40.weight", "721", false),
    ("submodule2.conv2d41.bias", "725", false),
    ("submodule2.conv2d41.weight", "724", false),
    ("submodule2.conv2d42.bias", "728", false),
    ("submodule2.conv2d42.weight", "727", false),
    ("submodule2.conv2d43.bias", "0.model.features.5.0.block.2.fc1.bias", false),
    ("submodule2.conv2d43.weight", "0.model.features.5.0.block.2.fc1.weight", false),
    ("submodule2.conv2d44.bias", "0.model.features.5.0.block.2.fc2.bias", false),
    ("submodule2.conv2d44.weight", "0.model.features.5.0.block.2.fc2.weight", false),
    ("submodule2.conv2d45.bias", "731", false),
    ("submodule2.conv2d45.weight", "730", false),
    ("submodule2.conv2d46.bias", "734", false),
    ("submodule2.conv2d46.weight", "733", false),
    ("submodule2.conv2d47.bias", "737", false),
    ("submodule2.conv2d47.weight", "736", false),
    ("submodule2.conv2d48.bias", "0.model.features.5.1.block.2.fc1.bias", false),
    ("submodule2.conv2d48.weight", "0.model.features.5.1.block.2.fc1.weight", false),
    ("submodule2.conv2d49.bias", "0.model.features.5.1.block.2.fc2.bias", false),
    ("submodule2.conv2d49.weight", "0.model.features.5.1.block.2.fc2.weight", false),
    ("submodule2.conv2d50.bias", "740", false),
    ("submodule2.conv2d50.weight", "739", false),
    ("submodule3.conv2d51.bias", "743", false),
    ("submodule3.conv2d51.weight", "742", false),
    ("submodule3.conv2d52.bias", "746", false),
    ("submodule3.conv2d52.weight", "745", false),
    ("submodule3.conv2d53.bias", "0.model.features.5.2.block.2.fc1.bias", false),
    ("submodule3.conv2d53.weight", "0.model.features.5.2.block.2.fc1.weight", false),
    ("submodule3.conv2d54.bias", "0.model.features.5.2.block.2.fc2.bias", false),
    ("submodule3.conv2d54.weight", "0.model.features.5.2.block.2.fc2.weight", false),
    ("submodule3.conv2d55.bias", "749", false),
    ("submodule3.conv2d55.weight", "748", false),
    ("submodule3.conv2d56.bias", "752", false),
    ("submodule3.conv2d56.weight", "751", false),
    ("submodule3.conv2d57.bias", "755", false),
    ("submodule3.conv2d57.weight", "754", false),
    ("submodule3.conv2d58.bias", "0.model.features.6.0.block.2.fc1.bias", false),
    ("submodule3.conv2d58.weight", "0.model.features.6.0.block.2.fc1.weight", false),
    ("submodule3.conv2d59.bias", "0.model.features.6.0.block.2.fc2.bias", false),
    ("submodule3.conv2d59.weight", "0.model.features.6.0.block.2.fc2.weight", false),
    ("submodule3.conv2d60.bias", "758", false),
    ("submodule3.conv2d60.weight", "757", false),
    ("submodule3.conv2d61.bias", "761", false),
    ("submodule3.conv2d61.weight", "760", false),
    ("submodule3.conv2d62.bias", "764", false),
    ("submodule3.conv2d62.weight", "763", false),
    ("submodule3.conv2d63.bias", "0.model.features.6.1.block.2.fc1.bias", false),
    ("submodule3.conv2d63.weight", "0.model.features.6.1.block.2.fc1.weight", false),
    ("submodule3.conv2d64.bias", "0.model.features.6.1.block.2.fc2.bias", false),
    ("submodule3.conv2d64.weight", "0.model.features.6.1.block.2.fc2.weight", false),
    ("submodule3.conv2d65.bias", "767", false),
    ("submodule3.conv2d65.weight", "766", false),
    ("submodule3.conv2d66.bias", "770", false),
    ("submodule3.conv2d66.weight", "769", false),
    ("submodule3.conv2d67.bias", "773", false),
    ("submodule3.conv2d67.weight", "772", false),
    ("submodule3.conv2d68.bias", "0.model.features.6.2.block.2.fc1.bias", false),
    ("submodule3.conv2d68.weight", "0.model.features.6.2.block.2.fc1.weight", false),
    ("submodule3.conv2d69.bias", "0.model.features.6.2.block.2.fc2.bias", false),
    ("submodule3.conv2d69.weight", "0.model.features.6.2.block.2.fc2.weight", false),
    ("submodule3.conv2d70.bias", "776", false),
    ("submodule3.conv2d70.weight", "775", false),
    ("submodule3.conv2d71.bias", "779", false),
    ("submodule3.conv2d71.weight", "778", false),
    ("submodule3.conv2d72.bias", "782", false),
    ("submodule3.conv2d72.weight", "781", false),
    ("submodule3.conv2d73.bias", "0.model.features.6.3.block.2.fc1.bias", false),
    ("submodule3.conv2d73.weight", "0.model.features.6.3.block.2.fc1.weight", false),
    ("submodule3.conv2d74.bias", "0.model.features.6.3.block.2.fc2.bias", false),
    ("submodule3.conv2d74.weight", "0.model.features.6.3.block.2.fc2.weight", false),
    ("submodule3.conv2d75.bias", "785", false),
    ("submodule3.conv2d75.weight", "784", false),
    ("submodule3.conv2d76.bias", "788", false),
    ("submodule3.conv2d76.weight", "787", false),
    ("submodule3.conv2d77.bias", "791", false),
    ("submodule3.conv2d77.weight", "790", false),
    ("submodule3.conv2d78.bias", "0.model.features.7.0.block.2.fc1.bias", false),
    ("submodule3.conv2d78.weight", "0.model.features.7.0.block.2.fc1.weight", false),
    ("submodule3.conv2d79.bias", "0.model.features.7.0.block.2.fc2.bias", false),
    ("submodule3.conv2d79.weight", "0.model.features.7.0.block.2.fc2.weight", false),
    ("submodule3.conv2d80.bias", "794", false),
    ("submodule3.conv2d80.weight", "793", false),
    ("submodule3.conv2d81.bias", "797", false),
    ("submodule3.conv2d81.weight", "796", false),
    ("submodule3.linear1.bias", "0.model.classifier.1.bias", false),
    ("submodule3.linear1.weight", "0.model.classifier.1.weight", true),
];

/// The network on `device`, with the weights of `model` (an ONNX file).
/// The same for MAEST ([`maest::Model`]), whose small constants (GELU's √2, layer norm's
/// epsilon) are Constant nodes rather than initializers. All 184 tensors of the conversion
/// matched; the style classifier's 6 are left out with it.
const MAEST_WEIGHTS: &[(&str, &str, bool)] = &[
    ("submodule1.constant10", "audio_spectrogram_transformer.encoder.layer.0.layernorm_before.weight", false),
    ("submodule1.constant11", "audio_spectrogram_transformer.encoder.layer.0.layernorm_before.bias", false),
    ("submodule1.constant14", "audio_spectrogram_transformer.encoder.layer.0.attention.attention.query.bias", false),
    ("submodule1.constant15", "audio_spectrogram_transformer.encoder.layer.0.attention.attention.key.bias", false),
    ("submodule1.constant16", "audio_spectrogram_transformer.encoder.layer.0.attention.attention.value.bias", false),
    ("submodule1.constant22", "audio_spectrogram_transformer.encoder.layer.0.layernorm_after.weight", false),
    ("submodule1.constant23", "audio_spectrogram_transformer.encoder.layer.0.layernorm_after.bias", false),
    ("submodule1.constant26", "/audio_spectrogram_transformer/encoder/layer.0/intermediate/intermediate_act_fn/Constant_output_0", false),
    ("submodule1.constant27", "/audio_spectrogram_transformer/encoder/layer.0/intermediate/intermediate_act_fn/Constant_1_output_0", false),
    ("submodule1.constant28", "/audio_spectrogram_transformer/encoder/layer.0/intermediate/intermediate_act_fn/Constant_2_output_0", false),
    ("submodule1.constant5", "/audio_spectrogram_transformer/embeddings/Expand_output_0", false),
    ("submodule1.constant6", "/audio_spectrogram_transformer/embeddings/Expand_1_output_0", false),
    ("submodule1.constant7", "audio_spectrogram_transformer.embeddings.position_embeddings", false),
    ("submodule1.constant8", "/audio_spectrogram_transformer/encoder/layer.0/layernorm_before/Constant_output_0", false),
    ("submodule1.constant9", "/audio_spectrogram_transformer/encoder/layer.0/layernorm_before/Constant_1_output_0", false),
    ("submodule1.conv2d1.bias", "audio_spectrogram_transformer.embeddings.patch_embeddings.projection.bias", false),
    ("submodule1.conv2d1.weight", "audio_spectrogram_transformer.embeddings.patch_embeddings.projection.weight", false),
    ("submodule1.linear1.weight", "_v_2639", false),
    ("submodule1.linear2.bias", "audio_spectrogram_transformer.encoder.layer.0.attention.output.dense.bias", false),
    ("submodule1.linear2.weight", "onnx::MatMul_1886", false),
    ("submodule1.linear3.bias", "audio_spectrogram_transformer.encoder.layer.0.intermediate.dense.bias", false),
    ("submodule1.linear3.weight", "onnx::MatMul_1887", false),
    ("submodule1.linear4.bias", "audio_spectrogram_transformer.encoder.layer.0.output.dense.bias", false),
    ("submodule1.linear4.weight", "onnx::MatMul_1888", false),
    ("submodule2.constant31", "audio_spectrogram_transformer.encoder.layer.1.layernorm_before.weight", false),
    ("submodule2.constant32", "audio_spectrogram_transformer.encoder.layer.1.layernorm_before.bias", false),
    ("submodule2.constant34", "audio_spectrogram_transformer.encoder.layer.1.attention.attention.query.bias", false),
    ("submodule2.constant35", "audio_spectrogram_transformer.encoder.layer.1.attention.attention.key.bias", false),
    ("submodule2.constant36", "audio_spectrogram_transformer.encoder.layer.1.attention.attention.value.bias", false),
    ("submodule2.constant41", "audio_spectrogram_transformer.encoder.layer.1.layernorm_after.weight", false),
    ("submodule2.constant42", "audio_spectrogram_transformer.encoder.layer.1.layernorm_after.bias", false),
    ("submodule2.constant47", "audio_spectrogram_transformer.encoder.layer.2.layernorm_before.weight", false),
    ("submodule2.constant48", "audio_spectrogram_transformer.encoder.layer.2.layernorm_before.bias", false),
    ("submodule2.constant50", "audio_spectrogram_transformer.encoder.layer.2.attention.attention.query.bias", false),
    ("submodule2.constant51", "audio_spectrogram_transformer.encoder.layer.2.attention.attention.key.bias", false),
    ("submodule2.constant52", "audio_spectrogram_transformer.encoder.layer.2.attention.attention.value.bias", false),
    ("submodule2.linear5.weight", "_v_2646", false),
    ("submodule2.linear6.bias", "audio_spectrogram_transformer.encoder.layer.1.attention.output.dense.bias", false),
    ("submodule2.linear6.weight", "onnx::MatMul_1899", false),
    ("submodule2.linear7.bias", "audio_spectrogram_transformer.encoder.layer.1.intermediate.dense.bias", false),
    ("submodule2.linear7.weight", "onnx::MatMul_1900", false),
    ("submodule2.linear8.bias", "audio_spectrogram_transformer.encoder.layer.1.output.dense.bias", false),
    ("submodule2.linear8.weight", "onnx::MatMul_1901", false),
    ("submodule2.linear9.weight", "_v_2653", false),
    ("submodule3.constant55", "audio_spectrogram_transformer.encoder.layer.2.layernorm_after.weight", false),
    ("submodule3.constant56", "audio_spectrogram_transformer.encoder.layer.2.layernorm_after.bias", false),
    ("submodule3.constant61", "audio_spectrogram_transformer.encoder.layer.3.layernorm_before.weight", false),
    ("submodule3.constant62", "audio_spectrogram_transformer.encoder.layer.3.layernorm_before.bias", false),
    ("submodule3.constant64", "audio_spectrogram_transformer.encoder.layer.3.attention.attention.query.bias", false),
    ("submodule3.constant65", "audio_spectrogram_transformer.encoder.layer.3.attention.attention.key.bias", false),
    ("submodule3.constant66", "audio_spectrogram_transformer.encoder.layer.3.attention.attention.value.bias", false),
    ("submodule3.constant69", "audio_spectrogram_transformer.encoder.layer.3.layernorm_after.weight", false),
    ("submodule3.constant70", "audio_spectrogram_transformer.encoder.layer.3.layernorm_after.bias", false),
    ("submodule3.linear10.bias", "audio_spectrogram_transformer.encoder.layer.2.attention.output.dense.bias", false),
    ("submodule3.linear10.weight", "onnx::MatMul_1912", false),
    ("submodule3.linear11.bias", "audio_spectrogram_transformer.encoder.layer.2.intermediate.dense.bias", false),
    ("submodule3.linear11.weight", "onnx::MatMul_1913", false),
    ("submodule3.linear12.bias", "audio_spectrogram_transformer.encoder.layer.2.output.dense.bias", false),
    ("submodule3.linear12.weight", "onnx::MatMul_1914", false),
    ("submodule3.linear13.weight", "_v_2660", false),
    ("submodule3.linear14.bias", "audio_spectrogram_transformer.encoder.layer.3.attention.output.dense.bias", false),
    ("submodule3.linear14.weight", "onnx::MatMul_1925", false),
    ("submodule3.linear15.bias", "audio_spectrogram_transformer.encoder.layer.3.intermediate.dense.bias", false),
    ("submodule3.linear15.weight", "onnx::MatMul_1926", false),
    ("submodule3.linear16.bias", "audio_spectrogram_transformer.encoder.layer.3.output.dense.bias", false),
    ("submodule3.linear16.weight", "onnx::MatMul_1927", false),
    ("submodule4.constant75", "audio_spectrogram_transformer.encoder.layer.4.layernorm_before.weight", false),
    ("submodule4.constant76", "audio_spectrogram_transformer.encoder.layer.4.layernorm_before.bias", false),
    ("submodule4.constant78", "audio_spectrogram_transformer.encoder.layer.4.attention.attention.query.bias", false),
    ("submodule4.constant79", "audio_spectrogram_transformer.encoder.layer.4.attention.attention.key.bias", false),
    ("submodule4.constant80", "audio_spectrogram_transformer.encoder.layer.4.attention.attention.value.bias", false),
    ("submodule4.constant83", "audio_spectrogram_transformer.encoder.layer.4.layernorm_after.weight", false),
    ("submodule4.constant84", "audio_spectrogram_transformer.encoder.layer.4.layernorm_after.bias", false),
    ("submodule4.constant89", "audio_spectrogram_transformer.encoder.layer.5.layernorm_before.weight", false),
    ("submodule4.constant90", "audio_spectrogram_transformer.encoder.layer.5.layernorm_before.bias", false),
    ("submodule4.constant92", "audio_spectrogram_transformer.encoder.layer.5.attention.attention.query.bias", false),
    ("submodule4.constant93", "audio_spectrogram_transformer.encoder.layer.5.attention.attention.key.bias", false),
    ("submodule4.constant94", "audio_spectrogram_transformer.encoder.layer.5.attention.attention.value.bias", false),
    ("submodule4.linear17.weight", "_v_2667", false),
    ("submodule4.linear18.bias", "audio_spectrogram_transformer.encoder.layer.4.attention.output.dense.bias", false),
    ("submodule4.linear18.weight", "onnx::MatMul_1938", false),
    ("submodule4.linear19.bias", "audio_spectrogram_transformer.encoder.layer.4.intermediate.dense.bias", false),
    ("submodule4.linear19.weight", "onnx::MatMul_1939", false),
    ("submodule4.linear20.bias", "audio_spectrogram_transformer.encoder.layer.4.output.dense.bias", false),
    ("submodule4.linear20.weight", "onnx::MatMul_1940", false),
    ("submodule4.linear21.weight", "_v_2674", false),
    ("submodule5.constant103", "audio_spectrogram_transformer.encoder.layer.6.layernorm_before.weight", false),
    ("submodule5.constant104", "audio_spectrogram_transformer.encoder.layer.6.layernorm_before.bias", false),
    ("submodule5.constant106", "audio_spectrogram_transformer.encoder.layer.6.attention.attention.query.bias", false),
    ("submodule5.constant107", "audio_spectrogram_transformer.encoder.layer.6.attention.attention.key.bias", false),
    ("submodule5.constant108", "audio_spectrogram_transformer.encoder.layer.6.attention.attention.value.bias", false),
    ("submodule5.constant111", "audio_spectrogram_transformer.encoder.layer.6.layernorm_after.weight", false),
    ("submodule5.constant112", "audio_spectrogram_transformer.encoder.layer.6.layernorm_after.bias", false),
    ("submodule5.constant97", "audio_spectrogram_transformer.encoder.layer.5.layernorm_after.weight", false),
    ("submodule5.constant98", "audio_spectrogram_transformer.encoder.layer.5.layernorm_after.bias", false),
    ("submodule5.linear22.bias", "audio_spectrogram_transformer.encoder.layer.5.attention.output.dense.bias", false),
    ("submodule5.linear22.weight", "onnx::MatMul_1951", false),
    ("submodule5.linear23.bias", "audio_spectrogram_transformer.encoder.layer.5.intermediate.dense.bias", false),
    ("submodule5.linear23.weight", "onnx::MatMul_1952", false),
    ("submodule5.linear24.bias", "audio_spectrogram_transformer.encoder.layer.5.output.dense.bias", false),
    ("submodule5.linear24.weight", "onnx::MatMul_1953", false),
    ("submodule5.linear25.weight", "_v_2681", false),
    ("submodule5.linear26.bias", "audio_spectrogram_transformer.encoder.layer.6.attention.output.dense.bias", false),
    ("submodule5.linear26.weight", "onnx::MatMul_1964", false),
    ("submodule5.linear27.bias", "audio_spectrogram_transformer.encoder.layer.6.intermediate.dense.bias", false),
    ("submodule5.linear27.weight", "onnx::MatMul_1965", false),
    ("submodule5.linear28.bias", "audio_spectrogram_transformer.encoder.layer.6.output.dense.bias", false),
    ("submodule5.linear28.weight", "onnx::MatMul_1966", false),
    ("submodule6.constant117", "audio_spectrogram_transformer.encoder.layer.7.layernorm_before.weight", false),
    ("submodule6.constant118", "audio_spectrogram_transformer.encoder.layer.7.layernorm_before.bias", false),
    ("submodule6.constant120", "audio_spectrogram_transformer.encoder.layer.7.attention.attention.query.bias", false),
    ("submodule6.constant121", "audio_spectrogram_transformer.encoder.layer.7.attention.attention.key.bias", false),
    ("submodule6.constant122", "audio_spectrogram_transformer.encoder.layer.7.attention.attention.value.bias", false),
    ("submodule6.constant125", "audio_spectrogram_transformer.encoder.layer.7.layernorm_after.weight", false),
    ("submodule6.constant126", "audio_spectrogram_transformer.encoder.layer.7.layernorm_after.bias", false),
    ("submodule6.constant131", "audio_spectrogram_transformer.encoder.layer.8.layernorm_before.weight", false),
    ("submodule6.constant132", "audio_spectrogram_transformer.encoder.layer.8.layernorm_before.bias", false),
    ("submodule6.constant134", "audio_spectrogram_transformer.encoder.layer.8.attention.attention.query.bias", false),
    ("submodule6.constant135", "audio_spectrogram_transformer.encoder.layer.8.attention.attention.key.bias", false),
    ("submodule6.constant136", "audio_spectrogram_transformer.encoder.layer.8.attention.attention.value.bias", false),
    ("submodule6.linear29.weight", "_v_2688", false),
    ("submodule6.linear30.bias", "audio_spectrogram_transformer.encoder.layer.7.attention.output.dense.bias", false),
    ("submodule6.linear30.weight", "onnx::MatMul_1977", false),
    ("submodule6.linear31.bias", "audio_spectrogram_transformer.encoder.layer.7.intermediate.dense.bias", false),
    ("submodule6.linear31.weight", "onnx::MatMul_1978", false),
    ("submodule6.linear32.bias", "audio_spectrogram_transformer.encoder.layer.7.output.dense.bias", false),
    ("submodule6.linear32.weight", "onnx::MatMul_1979", false),
    ("submodule6.linear33.weight", "_v_2695", false),
    ("submodule7.constant139", "audio_spectrogram_transformer.encoder.layer.8.layernorm_after.weight", false),
    ("submodule7.constant140", "audio_spectrogram_transformer.encoder.layer.8.layernorm_after.bias", false),
    ("submodule7.constant145", "audio_spectrogram_transformer.encoder.layer.9.layernorm_before.weight", false),
    ("submodule7.constant146", "audio_spectrogram_transformer.encoder.layer.9.layernorm_before.bias", false),
    ("submodule7.constant148", "audio_spectrogram_transformer.encoder.layer.9.attention.attention.query.bias", false),
    ("submodule7.constant149", "audio_spectrogram_transformer.encoder.layer.9.attention.attention.key.bias", false),
    ("submodule7.constant150", "audio_spectrogram_transformer.encoder.layer.9.attention.attention.value.bias", false),
    ("submodule7.constant153", "audio_spectrogram_transformer.encoder.layer.9.layernorm_after.weight", false),
    ("submodule7.constant154", "audio_spectrogram_transformer.encoder.layer.9.layernorm_after.bias", false),
    ("submodule7.linear34.bias", "audio_spectrogram_transformer.encoder.layer.8.attention.output.dense.bias", false),
    ("submodule7.linear34.weight", "onnx::MatMul_1990", false),
    ("submodule7.linear35.bias", "audio_spectrogram_transformer.encoder.layer.8.intermediate.dense.bias", false),
    ("submodule7.linear35.weight", "onnx::MatMul_1991", false),
    ("submodule7.linear36.bias", "audio_spectrogram_transformer.encoder.layer.8.output.dense.bias", false),
    ("submodule7.linear36.weight", "onnx::MatMul_1992", false),
    ("submodule7.linear37.weight", "_v_2702", false),
    ("submodule7.linear38.bias", "audio_spectrogram_transformer.encoder.layer.9.attention.output.dense.bias", false),
    ("submodule7.linear38.weight", "onnx::MatMul_2003", false),
    ("submodule7.linear39.bias", "audio_spectrogram_transformer.encoder.layer.9.intermediate.dense.bias", false),
    ("submodule7.linear39.weight", "onnx::MatMul_2004", false),
    ("submodule7.linear40.bias", "audio_spectrogram_transformer.encoder.layer.9.output.dense.bias", false),
    ("submodule7.linear40.weight", "onnx::MatMul_2005", false),
    ("submodule8.constant159", "audio_spectrogram_transformer.encoder.layer.10.layernorm_before.weight", false),
    ("submodule8.constant160", "audio_spectrogram_transformer.encoder.layer.10.layernorm_before.bias", false),
    ("submodule8.constant162", "audio_spectrogram_transformer.encoder.layer.10.attention.attention.query.bias", false),
    ("submodule8.constant163", "audio_spectrogram_transformer.encoder.layer.10.attention.attention.key.bias", false),
    ("submodule8.constant164", "audio_spectrogram_transformer.encoder.layer.10.attention.attention.value.bias", false),
    ("submodule8.constant167", "audio_spectrogram_transformer.encoder.layer.10.layernorm_after.weight", false),
    ("submodule8.constant168", "audio_spectrogram_transformer.encoder.layer.10.layernorm_after.bias", false),
    ("submodule8.constant173", "audio_spectrogram_transformer.encoder.layer.11.layernorm_before.weight", false),
    ("submodule8.constant174", "audio_spectrogram_transformer.encoder.layer.11.layernorm_before.bias", false),
    ("submodule8.constant176", "audio_spectrogram_transformer.encoder.layer.11.attention.attention.query.bias", false),
    ("submodule8.constant177", "audio_spectrogram_transformer.encoder.layer.11.attention.attention.key.bias", false),
    ("submodule8.constant178", "audio_spectrogram_transformer.encoder.layer.11.attention.attention.value.bias", false),
    ("submodule8.constant181", "audio_spectrogram_transformer.encoder.layer.11.layernorm_after.weight", false),
    ("submodule8.constant182", "audio_spectrogram_transformer.encoder.layer.11.layernorm_after.bias", false),
    ("submodule8.linear41.weight", "_v_2709", false),
    ("submodule8.linear42.bias", "audio_spectrogram_transformer.encoder.layer.10.attention.output.dense.bias", false),
    ("submodule8.linear42.weight", "onnx::MatMul_2016", false),
    ("submodule8.linear43.bias", "audio_spectrogram_transformer.encoder.layer.10.intermediate.dense.bias", false),
    ("submodule8.linear43.weight", "onnx::MatMul_2017", false),
    ("submodule8.linear44.bias", "audio_spectrogram_transformer.encoder.layer.10.output.dense.bias", false),
    ("submodule8.linear44.weight", "onnx::MatMul_2018", false),
    ("submodule8.linear45.weight", "_v_2716", false),
    ("submodule8.linear46.bias", "audio_spectrogram_transformer.encoder.layer.11.attention.output.dense.bias", false),
    ("submodule8.linear46.weight", "onnx::MatMul_2029", false),
    ("submodule8.linear47.bias", "audio_spectrogram_transformer.encoder.layer.11.intermediate.dense.bias", false),
    ("submodule8.linear47.weight", "onnx::MatMul_2030", false),
    ("submodule8.linear48.bias", "audio_spectrogram_transformer.encoder.layer.11.output.dense.bias", false),
    ("submodule8.linear48.weight", "onnx::MatMul_2031", false),
];

/// The model's f32 tensors by name: initializers, and the values of Constant nodes (named by
/// their output).
fn named_tensors(graph: &tract_onnx::pb::GraphProto) -> std::collections::HashMap<&str, &TensorProto> {
    let consts = graph.node.iter().filter(|n| n.op_type == "Constant").filter_map(|n| {
        let t = n.attribute.iter().find(|a| a.name == "value")?.t.as_ref()?;
        Some((n.output.first()?.as_str(), t))
    });
    graph.initializer.iter().map(|t| (t.name.as_str(), t)).chain(consts).collect()
}

/// The weights `table` names, read from `model`, as burn tensors.
fn read(model: &Path, table: &[(&str, &str, bool)]) -> Result<Vec<PackTensor>, String> {
    let proto = tract_onnx::onnx().proto_model_for_path(model).map_err(|e| format!("reading {}: {e}", model.display()))?;
    let graph = proto.graph.ok_or("the model has no graph")?;
    let named = named_tensors(&graph);
    let mut tensors = Vec::with_capacity(table.len());
    for (path, name, transposed) in table {
        let t = named.get(name).ok_or_else(|| format!("the model has no {name}"))?;
        // f32 only (TensorProto data type 1), as raw bytes or as floats.
        if t.data_type != 1 {
            return Err(format!("{name} is not f32"));
        }
        let mut bytes: Vec<u8> = if t.raw_data.is_empty() { t.float_data.iter().flat_map(|x| x.to_le_bytes()).collect() } else { t.raw_data.clone() };
        // A scalar constant is a one-element tensor in burn.
        let mut shape: Vec<usize> = if t.dims.is_empty() { vec![1] } else { t.dims.iter().map(|d| *d as usize).collect() };
        if bytes.len() != shape.iter().product::<usize>() * 4 {
            return Err(format!("{name} has the wrong size"));
        }
        if *transposed {
            let [r, c] = shape[..] else { return Err(format!("{name} is not a matrix")) };
            let mut out = vec![0u8; bytes.len()];
            for i in 0..r {
                for j in 0..c {
                    out[(j * r + i) * 4..(j * r + i + 1) * 4].copy_from_slice(&bytes[(i * c + j) * 4..(i * c + j + 1) * 4]);
                }
            }
            bytes = out;
            shape = vec![c, r];
        }
        tensors.push(PackTensor::new(path.to_string(), DType::F32, shape, None, Bytes::from_bytes_vec(bytes)));
    }
    Ok(tensors)
}

/// Every parameter of `net` filled, nothing left over.
fn fill<M: ModuleSnapshot>(net: &mut M, tensors: Vec<PackTensor>) -> Result<(), String> {
    let n = tensors.len();
    let r = net.apply(tensors, None, None, false);
    if !r.errors.is_empty() || !r.missing.is_empty() || !r.unused.is_empty() || r.applied.len() != n {
        return Err(format!(
            "the weights don't fit the network: {} applied, missing {:?}, unused {:?}, errors {:?}",
            r.applied.len(),
            r.missing,
            r.unused,
            r.errors
        ));
    }
    Ok(())
}

pub fn load(model: &Path, device: &Device) -> Result<effnet::Model, String> {
    let tensors = read(model, WEIGHTS)?;
    let mut net = effnet::Model::new(device);
    fill(&mut net, tensors)?;
    Ok(net)
}

pub fn load_maest(model: &Path, device: &Device) -> Result<maest::Model, String> {
    let tensors = read(model, MAEST_WEIGHTS)?;
    let mut net = maest::Model::new(device);
    fill(&mut net, tensors)?;
    Ok(net)
}
