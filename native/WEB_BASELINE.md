# M0 · Baseline WebApp và Native trên Lighthouse tổng hợp

Số liệu trên trang này thuộc lượt đo M0. [Nghiệm thu bản nội bộ 05](ACCEPTANCE.md) ghi riêng năm lần mở portable, 200 thao tác chuyển chương và bộ nhớ khi chạy hai worker CUDA. Các phép đo đó không thay thế dữ liệu gốc dưới đây.

Đo ngày **2026-12-13**, theo đồng hồ Windows tại máy thử. Phạm vi **Focused QA** theo skill [`story-audiobook-qa`](../.agents/skills/story-audiobook-qa/SKILL.md), đối chiếu [kế hoạch Native](../docs/KE_HOACH_CHUYEN_DOI_NATIVE.md). Đây là số đo phát triển trên máy dùng chung, chưa phải nghiệm thu hiệu năng hay dữ liệu phát hành.

## Môi trường và dữ liệu

- Windows 11 Pro build 26300; Intel Core i5-12400F, 12 logical processors; RAM vật lý 31,82 GiB.
- Python 3.12.10 trong `.venv`; Node 22.23.4; FFmpeg 8.0; Rust 1.100.1. Không build lại workspace trong lượt này.
- Phép đo Web dùng Chrome hệ thống **159.0.8154.58**, headless, viewport 1280 × 800 CSS px, DPR 1. Kiểm tra thao tác ban đầu dùng agent-browser CLI 0.45.0 với phiên riêng `m0-lighthouse-baseline`; Chrome do agent-browser chọn có phiên bản khác, nên số đo chính dùng đường dẫn Chrome hệ thống cố định.
- Git HEAD: `44f7c1afce506fbc10953ab05a2133a32a3fe3c1`, cùng các thay đổi đang có trong workspace dùng chung. Các SHA-256 dưới đây xác định chính xác phần nguồn và binary được quan sát; không coi executable đã có là bản build từ mọi thay đổi source đang diễn ra đồng thời.
- Không làm sạch cache hệ điều hành, không khởi động lại máy, không đổi cài đặt hệ thống. Mỗi lượt Web đo chính dùng profile Chrome mới; backend dùng chung một tiến trình trong cả năm lượt. Các lượt thăm dò đã đọc fixture trước đó. Tải CPU/GPU của các phiên khác không được kiểm soát. Không diễn giải lần số 1 thành cold boot.

Tạo mới fixture bằng `native/tools/make_demo.py`, sau đó sao chép riêng thành `web-library` và `native-library`. Mọi thư viện, log, profile, file tạm và script của lượt đo nằm trong **`native/target/m0-web-baseline-20260517/`**; phần số trong tên thư mục là ID lượt chạy, không phải ngày đo. Không dùng thư viện thật hay nội dung COTE.

Lighthouse có hai tập, project main #1 / active #2, phiên bản tập đang dùng, hai bản ngôn ngữ en/vi, câu dịch sửa tay, giọng khóa, work giả `done`/`uncertain`, MP3 đã có, chương Unicode chưa phân tích và chương 320.000 ký tự. Có mẫu schema v8/v11 bên dưới `legacy`; dự án chính v12. Chương có audio đang đối chiếu là **chapter 4**, nguyên tác tiếng Anh, 5 đoạn, 5 cue, MP3 dài **12,394125 giây**. Fixture chưa bao gồm mọi tình huống M0, chẳng hạn catalog hỏng; không suy rộng kết quả sang chúng.

| Đối tượng | SHA-256 |
|---|---|
| `native/tools/make_demo.py` | `9f8f0dfba28ddafd9870a07d7717cd7be5951dc302f824f066a463e9a8c15c6d` |
| `src/story_audiobook/chat/prompt_wire.py` | `3594f467f11c6668324efd7dcd1893f0bd89e0110bf4314cdc315779d89bfcb4` |
| `tests/test_prompt_wire.py` | `1fc64a58b51fe9e06deb9db567ddd1cd5591fc757c5b58456f1979413eb9953b` |
| Web `static/studio-react.js` | `cedc9b6d9c459204eef0a37cf12849d86bfda56182fb13dc0ffe4aaff59ea09c` |
| Fixture `expected.json` | `cfdfec6a97369db0463c170587fa14cd4035f0150c8cb7481fe44212de51d91d` |
| Manifest 14 tệp fixture, `fixture-manifest.json` | `857bf0aca2bfb535209bbdbb485d832126fe35d848cc39123fc3ab64b9dc8c3b` |
| Bản sao release `native-release.exe` | `09652b7c6f32325ab23cc7bc1816827f17c23be66d27d6ddd0f87be510bf0f05` |
| Bản sao test release `native-test.exe` | `bced4560a023598080ae6ebe00991997c1da50cabb8eeefebd264ed7085ea5ad` |

Release được sao từ `native/target/release/story-audiobook-native.exe`. Test được sao từ `native/target/release/build/story-audiobook-native/27895da402faef97/out/story_audiobook_native-27895da402faef97.exe`; `--list` xác nhận có `tests::native_reader_journey`. Sao executable vào thư mục đo để không giữ khóa binary các tác vụ khác có thể build lại.

## Cách đo và kết quả

**Các đồng hồ có điểm đầu/cuối khác nhau.** Web Library tính từ bắt đầu navigation tới khi có tile dự án được chọn và nút chương, rồi chờ hai `requestAnimationFrame`. Nó không gồm khởi động Chrome hay backend. Native window tính từ trước `Start-Process` tới `MainWindowHandle != 0`, lấy mẫu theo chu kỳ khoảng 5 ms. Native reader tính từ trước tạo cửa sổ Slint tới khi có dữ liệu và dựng được snapshot software renderer; không gồm Windows tạo tiến trình. Không lấy tỷ lệ nhanh/chậm giữa ba đồng hồ này.

### WebApp: năm lượt navigation với profile mới

Backend được mở bằng `python -u -m story_audiobook --port 0 --library <web-library>`. Thời gian từ tạo tiến trình tới dòng URL là **5.862,44 ms**, một mẫu, khi bộ kiểm thử Python cũng đang bắt đầu chạy. Đây là mốc CLI công bố URL, chưa phải HTTP/frontend tương tác được. Không cộng mẫu đơn này với trung vị frontend để suy ra thời gian end-to-end.

Web ban đầu tự chọn **tập 2, chapter 3**. Sau khi Library sẵn sàng, script đổi `#volume-select` sang tập 1 bằng sự kiện `change`, rồi đo đồng thời tới văn bản chapter 4 và audio. Reader kết thúc sau khi có câu mở đầu `At low tide, Nora` và hai animation frame. Audio kết thúc khi `#audio-player.currentSrc` thuộc `/chapters/4/audio` và `readyState >= 2`; cả năm lần thực tế đạt `readyState = 4`. Đây là dữ liệu đủ phát, không phải độ trễ từ nhấn Phát tới tiếng phát ra.

| Lượt | Library ready (ms) | DOMContentLoaded (ms) | load (ms) | Đổi tập → reader (ms) | Đổi tập → audio ready (ms) |
|---|---:|---:|---:|---:|---:|
| 1 | 1.368,50 | 658,00 | 701,00 | 1.315,20 | 1.498,60 |
| 2 | 2.746,10 | 656,90 | 675,80 | 5.010,20 | 5.328,30 |
| 3 | 1.485,20 | 756,60 | 841,20 | 985,40 | 1.098,50 |
| 4 | 1.088,50 | 568,00 | 642,10 | 538,20 | 606,60 |
| 5 | 961,50 | 495,70 | 515,00 | 546,30 | 631,40 |
| Trung vị | **1.368,50** | **656,90** | **675,80** | **985,40** | **1.098,50** |

Không báo P95 đáng tin cậy từ năm mẫu startup. Khoảng biến động lớn ở đổi tập cho thấy cần đo lại trong môi trường ít tải hơn trước khi đặt ngân sách hiệu năng.

### RAM khi chapter 4 đã đọc được và audio sẵn sàng

Đo sau điều kiện audio ready bằng `Get-CimInstance Win32_Process` và `Get-Process`. Chrome bắt đầu từ **PID chính xác của lượt chạy hiện tại**, cộng các descendant. Backend bắt đầu từ PID tiến trình khởi chạy, cộng descendant. Working set là tổng working set tiến trình, có thể đếm lại trang dùng chung; private bytes là `PrivateMemorySize64`, không phải private working set. Không đo peak, GPU/VRAM hay RAM worker khi nạp model.

| Lượt | Chrome processes | Chrome working set (MiB) | Chrome private bytes (MiB) | Backend working set (MiB) | Backend private bytes (MiB) |
|---|---:|---:|---:|---:|---:|
| 1 | 18 | 950,90 | 560,32 | 62,93 | 53,94 |
| 2 | 16 | 818,49 | 472,12 | 68,23 | 59,96 |
| 3 | 12 | 704,20 | 451,57 | 67,63 | 59,64 |
| 4 | 12 | 660,54 | 430,02 | 67,94 | 59,78 |
| 5 | 13 | 689,03 | 434,16 | 68,18 | 60,13 |

Backend có **2 process** trong cây: launcher của `.venv` và Python server. Không có TTS worker trong kịch bản chỉ đọc/phát MP3. Đây là Chrome riêng toàn bộ cây tiến trình, không phải riêng renderer của tab; không dùng số RAM này làm chi phí gia tăng của một tab trong trình duyệt người dùng đang mở.

Số RAM ở lượt thăm dò đầu đã bị loại vì chọn Chrome theo đường dẫn profile có thể gom nhiều cây. Script đo cuối nhận `chromePid` từ harness. Bản sao harness dưới `target` dọn Chrome bằng `taskkill /PID <PID sở hữu> /T /F`, thay cho chỉ dừng parent trên Windows. Không sửa harness trong `tests/`.

### Native release: năm lần mở tiến trình và năm lần reader journey

RAM lấy sau khi thấy window handle 700 ms. Các lần mở dưới đây dùng bản sao release và cùng `native-library`.

| Lượt | Tạo tiến trình → window handle (ms) | Working set (MiB) | Private bytes (MiB) | Process con | TCP listen |
|---|---:|---:|---:|---:|---:|
| 1 | 2.842,21 | 31,43 | 9,09 | 0 | 0 |
| 2 | 181,34 | 30,54 | 9,02 | 0 | 0 |
| 3 | 133,17 | 30,54 | 8,99 | 0 | 0 |
| 4 | 115,58 | 30,55 | 9,04 | 0 | 0 |
| 5 | 122,09 | 30,45 | 8,90 | 0 | 0 |

Native reader journey chạy release test đã có, bật `READER_MEASURE=1`. Mỗi lần chuyển tuần tự 40 chương, quay vòng cả ba chương, gồm chương dài 320.000 ký tự. Mốc kết thúc gồm snapshot Slint có văn bản. Kiểm tra MP3 chạy bất đồng bộ và không nằm trong đồng hồ này.

| Lượt | Reader ready (ms) | Chuyển chương n | Trung vị (ms) | P95 do test in (ms) | Max (ms) |
|---|---:|---:|---:|---:|---:|
| 1 | 139,96 | 40 | 31,42 | 61,68 | 77,32 |
| 2 | 209,90 | 40 | 38,57 | 54,96 | 64,48 |
| 3 | 184,23 | 40 | 39,76 | 88,88 | 124,48 |
| 4 | 204,33 | 40 | 34,15 | 73,67 | 146,15 |
| 5 | 211,34 | 40 | 38,65 | 80,76 | 116,05 |

Cả năm test pass. Một lượt riêng với `READER_AUDIO_TEST=1`, không bật `READER_MEASURE`, **pass trong 4,65 giây**: đi qua điều kiện playable, seek/highlight, phát ở volume 0, đổi ngôn ngữ/chương, chương dài và các thao tác demo. Test tự tạo bản sao tạm của Lighthouse trong `target`. Thời gian 4,65 giây là toàn kịch bản, **không phải latency audio ready**. Chưa có đồng hồ được hỗ trợ để lấy audio-ready Native trong phạm vi chỉ sửa báo cáo.

### Chuyển chương Web và giới hạn đối chiếu

Ở lượt Web số 1, chuyển 40 lần xen kẽ chapter 4/5 trong tập 1. Đo trong trang từ `.click()` trên nút chương tới khi subtitle có đúng chapter ID và hai animation frame:

| Điểm đến | n | Trung vị (ms) | P95 nearest rank (ms) | Max (ms) | Nội dung thật |
|---|---:|---:|---:|---:|---|
| Chapter 4 đã phân tích | 20 | 23,45 | 26,30 | 49,80 | 20/20 có câu nguyên tác |
| Chapter 5 chưa phân tích | 20 | 17,15 | 17,80 | 18,70 | 0/20 có nguyên văn; hiện thông báo cần phân tích |

Đây là vòng chuyển nội bộ sau khi tập đã mở, không gồm đổi tập hay network detail lần đầu. Native hiện được nguyên văn chương chưa phân tích và đo cả chương dài; Web hiển thị trạng thái bị chặn cho các chương đó. Vì vậy không coi bảng này là workload tương đương hoặc bằng chứng Web nhanh hơn/chậm hơn Native. Không gọi AI để lấp dữ liệu thiếu. Chưa đo P95 cuộn, input latency, IME thật, clipboard Windows, refresh màn hình vật lý, thư viện lớn hoặc GPU tích hợp.

## Kiểm thử Python tham chiếu M0–M6

Chạy toàn bộ **24 tệp trong bảng kiểm thử tham chiếu ở mục 5 của kế hoạch**, trong môi trường hiện có, không sửa Python sản phẩm. Kết quả lần đầy đủ: **555 passed, 2 failed, 2 skipped**, tổng **559** ca, **417,06 giây**. `regression.xml` và `regression.log` giữ chi tiết. Đây là bộ tham chiếu được liệt kê; không phải toàn bộ suite của repository hay nghiệm thu mọi mốc M0–M6.

| Nhóm theo kế hoạch | Passed | Failed | Skipped |
|---|---:|---:|---:|
| Thư viện/khóa: project_runs, volume_runs, read_snapshot_regression, series_store | 42 | 0 | 2 |
| Nhập/sửa: importers, studio_editions, studio_sentence_editing_and_voices | 33 | 0 | 0 |
| Giọng/worker: tts_installer, omni_grouped_worker, voice_policy, local_pause_cancellation | 71 | 2 | 0 |
| AI/token: chat_client, prompt_wire, script_pipeline, script_repair, usage_history | 329 | 0 | 0 |
| Phục hồi: request_recovery, rerun_progress, production_history, web_run_recovery | 43 | 0 | 0 |
| Audio/xuất: audio_freshness_contract, mp3_timing, m4b, edition_exports_and_media | 37 | 0 | 0 |

Các lỗi và lần chạy lại riêng:

- `test_local_pause_cancellation.py::test_merge_chapters_pause_preserves_old_merged_mp3[verify]`: lần đầy đủ mất **4,985 giây**, vượt assertion `< 4,0`; chạy lại riêng **pass**.
- `test_local_pause_cancellation.py::test_tts_session_cpu_batch_timeout_budget_and_gpu_pause_preservation`: lần đầy đủ timeout **0,5 giây** ở `load` của worker giả CPU; lần chạy lại vẫn **fail**, timeout **0,5 giây** khi `load` worker giả CUDA. Không tải model hay dùng CUDA thật. Chưa xác định nguyên nhân gốc; không gắn nhãn lỗi có sẵn ở commit gốc vì chưa chạy đối chứng trên checkout commit gốc.
- Lượt chạy lại hai node: **1 passed, 1 failed**, **7,92 giây**, không skipped; `recheck.log` và `recheck.xml`.
- Chạy riêng lần thứ hai sau đó cho cả hai trường hợp quá giờ đã đạt **2 passed trong 7,19 giây**. Log lưu ở `target/python-timing-recheck.log`. Kết quả này không thay thế số liệu lần chạy đầy đủ. Chưa xác định nguyên nhân độ trễ dao động.
- `test_project_runs.py:201`: skipped vì không có quyền tạo symlink.
- `test_series_store.py:316`: skipped vì directory symlink bị Windows từ chối, WinError 1314. Không đổi quyền hệ thống để mở các ca này.

Các bài AI/TTS dùng fake, shim hoặc HTTP loopback của suite; không chạy production, trả phí hay model thật. Bộ browser E2E đầy đủ `scripts/test-web-e2e.ps1` **chưa chạy**: lượt này không sửa UI, chỉ đo baseline tập trung bằng agent-browser và CDP. Figma, responsive/VFX acceptance **chưa kiểm** vì không thuộc phép đo và không có frame được chỉ định. Không suy ra các cổng đó pass.

## Lệnh và artifact

Các lệnh chạy từ gốc repository, trừ chỗ ghi rõ `cd native`. Để tạo lại lượt khác, chọn thư mục đích mới; `make_demo.py` chủ động từ chối ghi đè.

```bash
baseline="$(pwd -W)/native/target/m0-web-baseline-20260517"
mkdir -p native/target/m0-web-baseline-20260517/tmp
PYTHONDONTWRITEBYTECODE=1 \
TEMP="$baseline/tmp" \
TMP="$baseline/tmp" \
.venv/Scripts/python.exe native/tools/make_demo.py \
  native/target/m0-web-baseline-20260517/fixture

# start.py sao hai bản fixture, chạy CLI với --port 0 --library, lưu PID/URL,
# và khởi chạy lệnh pytest đầy đủ dưới đây; không gọi lại trên thư mục đã tồn tại.
PYTHONDONTWRITEBYTECODE=1 .venv/Scripts/python.exe \
  native/target/m0-web-baseline-20260517/start.py

agent-browser --session m0-lighthouse-baseline \
  --profile "$baseline/browser-profile" \
  open http://127.0.0.1:55160
agent-browser --session m0-lighthouse-baseline snapshot -i
agent-browser --session m0-lighthouse-baseline select '@e30' 1
agent-browser --session m0-lighthouse-baseline snapshot -i
agent-browser --session m0-lighthouse-baseline screenshot \
  "$baseline/web-volume1.png"
agent-browser --session m0-lighthouse-baseline errors
agent-browser --session m0-lighthouse-baseline close

TEMP="$baseline/tmp" \
TMP="$baseline/tmp" \
node native/target/m0-web-baseline-20260517/measure-web.mjs

cd native
source .tools/env.sh
powershell.exe -NoProfile -ExecutionPolicy Bypass \
  -File target/m0-web-baseline-20260517/measure-native.ps1
READER_DEMO="$baseline/native-library" \
READER_AUDIO_TEST=1 \
TEMP="$baseline/tmp" \
TMP="$baseline/tmp" \
target/m0-web-baseline-20260517/native-test.exe native_reader_journey --ignored --nocapture
```

URL và accessibility ref trong transcript là giá trị lịch sử: lấy URL mới từ `server.json` và ref mới từ snapshot khi tái hiện. Đã dùng `agent-browser eval` để đối chiếu reader, selected edition và nguồn audio; không thấy lỗi trong lệnh `errors`. Năm lượt CDP đo chính gọi `assertNoErrors()`, không có ngoại lệ JS, console error hoặc lỗi CSP mà harness ghi nhận. Chưa lưu một trace network bao quát mọi lưu lượng nền của Chrome. Log backend không có `POST .../run`; kịch bản chỉ chọn sách/tập/chương và dùng audio đã có, AI chưa cấu hình.

Lệnh pytest đầy đủ do `start.py` chạy, với `TEMP`/`TMP` trỏ vào thư mục `tmp` ở trên và `PYTHONDONTWRITEBYTECODE=1`:

```bash
.venv/Scripts/python.exe -m pytest -q -rs -p no:cacheprovider \
  --basetemp=native/target/m0-web-baseline-20260517/pytest-tmp \
  --junitxml=native/target/m0-web-baseline-20260517/regression.xml \
  tests/test_project_runs.py tests/test_volume_runs.py \
  tests/test_read_snapshot_regression.py tests/test_series_store.py \
  tests/test_importers.py tests/test_studio_editions.py \
  tests/test_studio_sentence_editing_and_voices.py \
  tests/test_tts_installer.py tests/test_omni_grouped_worker.py \
  tests/test_voice_policy.py tests/test_local_pause_cancellation.py \
  tests/test_chat_client.py tests/test_prompt_wire.py tests/test_script_pipeline.py \
  tests/test_script_repair.py tests/test_usage_history.py \
  tests/test_request_recovery.py tests/test_rerun_progress.py \
  tests/test_production_history.py tests/test_web_run_recovery.py \
  tests/test_audio_freshness_contract.py tests/test_mp3_timing.py \
  tests/test_m4b.py tests/test_edition_exports_and_media.py

.venv/Scripts/python.exe -m pytest -q -rs -p no:cacheprovider \
  --basetemp=native/target/m0-web-baseline-20260517/recheck-tmp \
  --junitxml=native/target/m0-web-baseline-20260517/recheck.xml \
  'tests/test_local_pause_cancellation.py::test_merge_chapters_pause_preserves_old_merged_mp3[verify]' \
  tests/test_local_pause_cancellation.py::test_tts_session_cpu_batch_timeout_budget_and_gpu_pause_preservation

.venv/Scripts/python.exe -m ruff check native/target/m0-web-baseline-20260517/start.py
```

Ruff pass cho tệp Python helper duy nhất được viết trong lượt này. Không tạo crate, không sửa Cargo manifest/lock, không sửa source WebApp/Native, không commit hay xuất bản. `measure-native.ps1` dùng `Start-Process` và chờ rõ ràng vì executable test có GUI subsystem; cách gọi trực tiếp trong PowerShell trả quyền điều khiển trước khi test hoàn tất và không cho `$LASTEXITCODE` hữu ích. Các lần thử shell đó bị loại khỏi bảng.

Artifact chính dưới thư mục lượt chạy: `server.json`, `server.log`, `fixture-manifest.json`, `web-metrics.json`, `native-metrics.json`, `native-journey-{1..5}.log`, `native-audio-journey.log`, `summary.json`, JUnit/log Python, `web-volume1.png`, `web-1-reader.png`, và các helper `start.py`, `measure-web.mjs`, `ram.ps1`, `measure-native.ps1`, bản sao `cdp_harness.mjs`. Các helper và dữ liệu nằm trong `target` bị Git bỏ qua, không phải công cụ mới được phân phối cùng dự án.

## Bảo toàn và dọn dẹp

Đối chiếu SHA-256 sau khi đo: **cả 14 tệp trong `native-library` khớp fixture gốc**, không chỉ database. Web dùng bản sao riêng, được phép ghi lựa chọn giao diện vào dữ liệu thử. Không chạm thư viện khác.

Đã đóng đúng phiên agent-browser, dừng từng tiến trình Native do script mở và dọn cây Chrome theo PID của từng lượt. Backend lịch sử PID **29752** được dừng bằng `taskkill.exe /PID 29752 /T /F` sau khi đo; đây là PID lịch sử, không tái dùng lệnh đó trong phiên khác. Kiểm tra cuối không còn process mang đường dẫn lượt chạy ngoài shell kiểm tra; kết nối TCP tới cổng thử **55160** thất bại như mong đợi. Không dừng tiến trình của phiên khác.

Điểm tích hợp dùng lại được: fixture generator và `expected.json`; CLI Web `--port 0 --library`; selector `#volume-select`, `button.chapter-item[data-chapter-id]`, `.reader-subtitle-btn`, `#reader-pane`, `#audio-player`; Native test `native_reader_journey` với `READER_DEMO`, `READER_MEASURE`, `READER_AUDIO_TEST`. Không thêm API sản phẩm. Các số liệu cho thấy Native có working set nhỏ hơn rõ rệt trong mẫu đọc này, nhưng các đồng hồ startup, workload chuyển chương và điểm audio-ready chưa tương đương; cần chuẩn hóa chúng trước khi chốt tiêu chí chuyển mặc định sang Native.
