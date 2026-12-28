#pragma once
#include <windows.h>
#include <uiautomation.h>
#include <wrl/client.h>
#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <memory>
#include <string>

class SelectionActions {
  using Value = flutter::EncodableValue;
  using Map = flutter::EncodableMap;
  using Element = Microsoft::WRL::ComPtr<IUIAutomationElement>;
  using Range = Microsoft::WRL::ComPtr<IUIAutomationTextRange>;
  using ValuePattern = Microsoft::WRL::ComPtr<IUIAutomationValuePattern>;
  struct Snapshot {
    HWND window = nullptr;
    Element editor;
    Range range;
    std::wstring text;
    ULONGLONG at = 0;
  };
  Microsoft::WRL::ComPtr<IUIAutomation> automation_;
  Snapshot saved_;
  unsigned long serial_ = 0;
  flutter::MethodChannel<> actions_;

  static std::string Utf8(const std::wstring& text) {
    int count = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text.c_str(), -1,
                                    nullptr, 0, nullptr, nullptr);
    if (count < 2) return {};
    std::string out(count, 0);
    WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text.c_str(), -1,
                        out.data(), count, nullptr, nullptr);
    out.pop_back();
    return out;
  }

  bool Capture(Snapshot& result, const std::string& expected = {}, bool* copy = nullptr) {
    if (!automation_ && FAILED(CoCreateInstance(CLSID_CUIAutomation, nullptr,
        CLSCTX_INPROC_SERVER, IID_PPV_ARGS(automation_.GetAddressOf())))) return false;
    result.window = GetForegroundWindow();
    DWORD pid = 0;
    GetWindowThreadProcessId(result.window, &pid);
    if (!pid || pid == GetCurrentProcessId() ||
        (!expected.empty() && std::to_string(pid) != expected)) return false;
    BOOL password = TRUE;
    int owner = 0;
    Microsoft::WRL::ComPtr<IUIAutomationTextPattern> pattern;
    Microsoft::WRL::ComPtr<IUIAutomationTextRangeArray> ranges;
    int count = 0;
    if (FAILED(automation_->GetFocusedElement(&result.editor)) || !result.editor ||
        FAILED(result.editor->get_CurrentProcessId(&owner)) || static_cast<DWORD>(owner) != pid ||
        FAILED(result.editor->get_CurrentIsPassword(&password)) || password) return false;
    // Only fall back for a verified non-password control without an accessible
    // selection API. An empty range or a multi-selection is not a copy request.
    if (FAILED(result.editor->GetCurrentPatternAs(UIA_TextPatternId,
            IID_PPV_ARGS(pattern.GetAddressOf()))) || !pattern ||
        FAILED(pattern->GetSelection(&ranges)) || !ranges) {
      if (copy) *copy = true;
      return false;
    }
    if (FAILED(ranges->get_Length(&count)) || count != 1 ||
        FAILED(ranges->GetElement(0, &result.range)) || !result.range) return false;
    BSTR source = nullptr;
    if (FAILED(result.range->GetText(16001, &source)) || !source) return false;
    result.text.assign(source, SysStringLen(source));
    SysFreeString(source);
    result.at = GetTickCount64();
    return !result.text.empty() && result.text.size() <= 16000 &&
           result.text.find(L'\0') == std::wstring::npos;
  }

  // ValuePattern writes the entire field. Never use it for a partial range.
  static ValuePattern Writable(const Snapshot& s) {
    ValuePattern value;
    BOOL read_only = TRUE;
    BSTR original = nullptr;
    if (FAILED(s.editor->GetCurrentPatternAs(UIA_ValuePatternId,
          IID_PPV_ARGS(value.GetAddressOf()))) || !value ||
        FAILED(value->get_CurrentIsReadOnly(&read_only)) || read_only ||
        FAILED(value->get_CurrentValue(&original)) || !original) return {};
    bool whole = s.text == std::wstring(original, SysStringLen(original));
    SysFreeString(original);
    return whole ? value : ValuePattern{};
  }

  bool Replace(const Map& args) {
    Snapshot original = std::move(saved_);
    saved_ = {};
    const auto token = args.find(Value("token"));
    const auto text = args.find(Value("text"));
    if (token == args.end() || text == args.end() || !original.editor ||
        !std::holds_alternative<std::string>(text->second) ||
        !std::holds_alternative<std::string>(token->second) ||
        std::get<std::string>(token->second) != std::to_string(serial_) ||
        GetTickCount64() - original.at > 120000 || !SetForegroundWindow(original.window)) return false;
    Snapshot now;
    BOOL same = FALSE;
    if (!Capture(now) || now.window != original.window || original.text != now.text ||
        FAILED(automation_->CompareElements(original.editor.Get(), now.editor.Get(), &same)) ||
        !same || FAILED(original.range->Compare(now.range.Get(), &same)) || !same) return false;
    auto value = Writable(now);
    if (!value) return false;
    const auto& input = std::get<std::string>(text->second);
    int size = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, input.c_str(), -1, nullptr, 0);
    if (size < 2 || input.find('\0') != std::string::npos) return false;
    std::wstring out(size, 0);
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, input.c_str(), -1, out.data(), size)) return false;
    BSTR replacement = SysAllocString(out.c_str());
    if (!replacement) return false;
    HRESULT status = value->SetValue(replacement);
    SysFreeString(replacement);
    return SUCCEEDED(status);
  }

 public:
  explicit SelectionActions(flutter::BinaryMessenger* messenger)
      : actions_(messenger, "liftgate/sidebar/actions", &flutter::StandardMethodCodec::GetInstance()) {
    actions_.SetMethodCallHandler([this](const auto& call, auto result) {
      if (call.method_name() == "selection") {
        saved_ = {};
        Snapshot current;
        const auto pid = call.arguments() ? std::get_if<std::string>(call.arguments()) : nullptr;
        bool copy = false;
        if (!pid || pid->empty() || !Capture(current, *pid, &copy)) {
          result->Success(Value(Map{{Value("copy"), Value(copy)}}));
          return;
        }
        Map reply{{Value("text"), Value(Utf8(current.text))}};
        if (Writable(current)) {
          saved_ = std::move(current);
          reply[Value("token")] = Value(std::to_string(++serial_));
        }
        result->Success(Value(reply));
      } else if (call.method_name() == "replace" && call.arguments() &&
                 std::holds_alternative<Map>(*call.arguments())) {
        result->Success(Value(Replace(std::get<Map>(*call.arguments()))));
      } else if (call.method_name() == "discard") {
        saved_ = {};
        result->Success();
      } else {
        result->NotImplemented();
      }
    });
  }
  ~SelectionActions() { actions_.SetMethodCallHandler(nullptr); }
};
