// VoxDrop: minimal C-ABI wrapper around google/mecari for a standalone
// WebAssembly module (no Embind / no JS glue).
//
// Built by .github/workflows/build-mecari-wasm.yml inside a google/mecari
// checkout (this file is copied to mecari/voxdrop_standalone/).
//
// Exports (wasm32, so every pointer/size is a 32-bit integer):
//   mecari_alloc(len) -> ptr              malloc wrapper (never returns 0 for len 0)
//   mecari_free(ptr, len)                 free wrapper
//   mecari_init(model_ptr, model_len) -> i32
//       Takes OWNERSHIP of a buffer obtained from mecari_alloc that holds an
//       UNCOMPRESSED mecari_*_pitch.bin. 0 = ok, negative = error.
//       The buffer must not be freed by the caller afterwards.
//   mecari_predict(text_ptr, text_len, out_ptr, out_cap) -> i32
//       >= 0: number of UTF-8 bytes written to out.
//       <  0: -(required size) when out_cap is too small,
//             or one of the MECARI_E_* codes below (all <= -1000000000).
//   mecari_destroy()                      drops the analyzer and the model buffer
//   mecari_last_error(out_ptr, out_cap) -> i32   copies the last error message
//
// Output format of mecari_predict (one pronunciation part per line):
//   <flag><down>\t<hiragana pron>\t<surface>\n
//   flag: '^' = an accent phrase starts here, '>' = continues the phrase,
//         '-' = no accent label (e.g. silence / unknown)
//   down: down-pitch mora index inside this part (0 = no down step here)
//   surface: the token's (normalized) surface text on the token's first part,
//            empty on the following parts of the same token. Tabs and
//            newlines are replaced with spaces.
// Special prons from Mecari are passed through ("∅", "*", "sil...").

#include <cstddef>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <optional>
#include <string>
#include <vector>

#include "absl/status/status.h"
#include "absl/status/statusor.h"
#include "absl/strings/str_cat.h"
#include "absl/strings/string_view.h"
#include "flatbuffers/buffer.h"
#include "flatbuffers/flatbuffer_builder.h"
#include "flatbuffers/verifier.h"
#include "mecari/input_normalization.h"
#include "mecari/japanese_analyzer_linear.h"
#include "mecari/japanese_analyzer_linear_resources.h"
#include "mecari/japanese_lattice_mecari.h"
#include "mecari/japanese_model_linear.lite.fbs.h"
#include "mecari/japanese_node_mecari.h"
#include "mecari/pitch_accent/japanese_accent_label.h"
#include "mecari/util.h"
#include "mecari/web_demo/wasm_icu_init.h"

#define MECARI_EXPORT(name) extern "C" __attribute__((used, export_name(name)))

namespace {

constexpr int32_t MECARI_E_NOT_INITIALIZED = -1000000001;
constexpr int32_t MECARI_E_ANALYZE = -1000000002;
constexpr int32_t MECARI_E_BAD_ARG = -1000000003;

using Analyzer = mecari::JapaneseAnalyzerLinear<mecari::JapaneseLatticeMecari>;

struct State {
  void* model = nullptr;  // owned, allocated with mecari_alloc (malloc)
  size_t model_len = 0;
  std::unique_ptr<Analyzer> analyzer;
};

State* g_state = nullptr;
std::string* g_last_error = nullptr;

void SetError(absl::string_view msg) {
  if (g_last_error == nullptr) g_last_error = new std::string();
  g_last_error->assign(msg.data(), msg.size());
}

void Destroy() {
  if (g_state == nullptr) return;
  g_state->analyzer.reset();
  std::free(g_state->model);
  delete g_state;
  g_state = nullptr;
}

absl::Status Init(void* model, size_t len) {
  if (absl::Status s = mecari::web_demo::EnsureIcuDataInitialized(); !s.ok()) {
    return s;
  }
  if (len < flatbuffers::FlatBufferBuilder::kFileIdentifierLength + 4) {
    return absl::InvalidArgumentError("model is too small");
  }
  if (reinterpret_cast<uintptr_t>(model) % 8 != 0) {
    return absl::InvalidArgumentError("model buffer is not 8-byte aligned");
  }
  flatbuffers::Verifier::Options opts;
  opts.max_tables = 10'000'000;
  flatbuffers::Verifier verifier(static_cast<const uint8_t*>(model), len, opts);
  if (!mecari::VerifyJapaneseAnalyzerWithLinearNodeAndAccentScorerDataBuffer(
          verifier)) {
    return absl::InvalidArgumentError(
        "not a Mecari linear+accent (*_pitch.bin) model");
  }
  absl::StatusOr<mecari::OwnedJapaneseAnalyzerLinearResources> resources =
      mecari::OwnedJapaneseAnalyzerLinearResources::BuildFromRoot(model);
  if (!resources.ok()) return resources.status();
  auto analyzer = std::make_unique<Analyzer>(*std::move(resources));
  if (absl::Status s = analyzer->status(); !s.ok()) return s;

  Destroy();
  g_state = new State();
  g_state->model = model;
  g_state->model_len = len;
  g_state->analyzer = std::move(analyzer);
  return absl::OkStatus();
}

absl::StatusOr<std::string> Predict(absl::string_view raw) {
  std::string out;
  absl::StatusOr<std::string> normalized = mecari::NormalizeAndRewrite(raw);
  if (!normalized.ok()) return normalized.status();
  const absl::string_view input =
      mecari_util::StripTrailingWhitespace(*normalized);
  if (input.empty()) return out;

  mecari::JapaneseLatticeMecari lattice(/*debug=*/false);
  absl::StatusOr<std::vector<mecari::JapaneseNodeMecari*>> best =
      g_state->analyzer->Analyze(input, &lattice, /*diagnostics=*/nullptr);
  if (!best.ok()) return best.status();
  if (absl::Status s = g_state->analyzer->PredictAccents(&lattice, *best,
                                                         /*diagnostics=*/nullptr);
      !s.ok()) {
    return s;
  }
  for (const mecari::JapaneseNodeMecari* node : *best) {
    bool first = true;
    for (const auto& sub : node->subnodes) {
      const std::optional<mecari::JapaneseAccentLabel> accent = sub.accent();
      if (accent.has_value()) {
        out += accent->phrase_start ? '^' : '>';
        absl::StrAppend(&out, static_cast<int>(accent->type));
      } else {
        out += "-0";
      }
      out += '\t';
      out += sub.pron();
      out += '\t';
      if (first) {
        for (const char c : node->surface()) {
          out += (c == '\t' || c == '\n' || c == '\r') ? ' ' : c;
        }
        first = false;
      }
      out += '\n';
    }
  }
  return out;
}

}  // namespace

MECARI_EXPORT("mecari_alloc") void* mecari_alloc(size_t len) {
  return std::malloc(len == 0 ? 1 : len);
}

MECARI_EXPORT("mecari_free") void mecari_free(void* ptr, size_t /*len*/) {
  std::free(ptr);
}

MECARI_EXPORT("mecari_init") int32_t mecari_init(void* model, size_t len) {
  if (model == nullptr) {
    SetError("model pointer is null");
    return -1;
  }
  absl::Status s = Init(model, len);
  if (!s.ok()) {
    SetError(s.ToString());
    std::free(model);  // ownership was transferred even on failure
    return -2;
  }
  return 0;
}

MECARI_EXPORT("mecari_predict")
int32_t mecari_predict(const char* text, size_t text_len, char* out,
                       size_t out_cap) {
  if (g_state == nullptr) {
    SetError("mecari_init has not been called");
    return MECARI_E_NOT_INITIALIZED;
  }
  if (text == nullptr && text_len != 0) {
    SetError("text pointer is null");
    return MECARI_E_BAD_ARG;
  }
  absl::StatusOr<std::string> res =
      Predict(absl::string_view(text == nullptr ? "" : text, text_len));
  if (!res.ok()) {
    SetError(res.status().ToString());
    return MECARI_E_ANALYZE;
  }
  if (res->size() > out_cap) {
    return -static_cast<int32_t>(res->size());
  }
  if (!res->empty()) std::memcpy(out, res->data(), res->size());
  return static_cast<int32_t>(res->size());
}

MECARI_EXPORT("mecari_destroy") void mecari_destroy() { Destroy(); }

MECARI_EXPORT("mecari_last_error")
int32_t mecari_last_error(char* out, size_t out_cap) {
  if (g_last_error == nullptr) return 0;
  const size_t n = g_last_error->size() < out_cap ? g_last_error->size() : out_cap;
  if (n > 0) std::memcpy(out, g_last_error->data(), n);
  return static_cast<int32_t>(n);
}
