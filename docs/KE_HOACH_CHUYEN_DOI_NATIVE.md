# Kế hoạch chuyển Noveloud sang Rust, Slint và SQLite

**Kế hoạch lịch sử từ bản thử 28b.** Mã ứng dụng hiện nằm trong `native/`. Các liên kết mã WebApp dùng commit `44f7c1a` tại thời điểm lập kế hoạch. Xem [mốc kiểm thử tương thích](../native/WEBAPP-CUTOVER.md). Xem [hướng dẫn Studio Native](../native/README.md) và [bảng nghiệm thu](../native/ACCEPTANCE.md) để biết trạng thái hiện tại.

**Mục tiêu** · Người dùng cài một lần, mở Studio từ Desktop, chọn sách, nghe thử và xuất audiobook. Slint hiển thị giao diện trực tiếp. Rust quản lý dữ liệu và tác vụ. Python chỉ chạy khi cần bộ đọc AI cục bộ. Ứng dụng hoạt động độc lập với trình duyệt, WebView và máy chủ HTTP nội bộ. Kết nối AI bên ngoài, tải model và cập nhật vẫn cần mạng khi sử dụng.

**Bản thử đầu tiên** · Mở một bản sao thư viện có nhiều tập, chọn đúng phiên bản, đọc song song nguyên tác và bản dịch, phát MP3 đã có và nhảy đến câu đang đọc. Đo độ mượt, RAM và độ chính xác của highlight trước khi đầu tư chuyển toàn bộ pipeline.

## 1. Phạm vi và cách chuyển giao

- Phát triển trong `native/` cùng repository. Giữ WebApp dùng được trong suốt thời gian chuyển đổi. Dùng cùng dữ liệu kiểm thử và cùng bộ phản hồi AI đã lưu để so sánh hai bản.
- Bản đầu chỉ đọc. Các mốc có ghi chạy trên thư viện thử tách biệt. Mở ghi trên thư viện thật sau khi đã thử khôi phục và người dùng chọn chuyển đổi. Mỗi dự án chỉ có một ứng dụng được quyền ghi tại một thời điểm.
- Giữ giao diện Studio bốn cột, hai ngôn ngữ giao diện Việt và Anh, 14 ngôn ngữ đầu ra, nhiều tập và nhiều bản đọc. Đọc nguyên tác bỏ bước dịch. Chuyển bản đọc hoặc mở sách không gọi AI. Đối chiếu với [phạm vi sản phẩm](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/PRODUCT.md), [ngôn ngữ giao diện](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/frontend/src/i18n/prepaint.js) và [ngôn ngữ đầu ra](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/frontend/src/i18n/languages.js).
- Giữ cấu trúc dự án, SQLite, bản dịch sửa tay, phân vai, mẫu giọng, lịch sử token và file xuất. Ở bản đầu, giữ định dạng cấu hình tương thích. Các tính năng mới như tìm kiếm FTS5, kho vector, đồng bộ đám mây và chuyển suy luận ONNX sang Rust có lịch riêng sau khi ứng dụng hoạt động ổn định.
- Mốc tham chiếu lúc lập kế hoạch là `44f7c1a` cùng thay đổi sắp xếp prompt trong `chat/prompt_wire.py` và `tests/test_prompt_wire.py` ở thư mục làm việc. Khi bắt đầu, ghi lại commit và mã băm của bộ dữ liệu đối chiếu, bao gồm thay đổi này. Mỗi sửa lỗi ở WebApp trong thời gian chuyển tiếp cần được đối chiếu với bản Native tương ứng.

## 2. Kiến trúc đích và trách nhiệm

```text
Slint UI  ── lệnh người dùng ──► Rust core ── trạng thái và tiến độ ──► Slint UI
                                    │
              ┌─────────────────────┼────────────────────┐
              ▼                     ▼                    ▼
      Thư viện và SQLite     Điều phối sản xuất     Phát và xuất audio
                                    │                    │
                         ┌──────────┴──────────┐      FFmpeg
                         ▼                     ▼
                  API AI qua HTTPS      Python TTS Worker
                                         JSON Lines qua stdio
```

Dùng Cargo workspace trong `native/`. Bắt đầu với `app`, `core`, `storage` và `ui/` cho Slint. Tách các crate còn lại khi có chức năng chạy được và kiểm thử riêng. Tên lệnh trong bảng là đề xuất cho Rust.

| Module | Giao diện và trách nhiệm | Mã hiện tại cần đối chiếu |
|---|---|---|
| `app` và `ui/` | Chuyển thao tác thành lệnh, nhận kết quả theo ID tác vụ và phiên bản dữ liệu. Slint chỉ cập nhật trên luồng giao diện. Đọc ổ đĩa, giải mã audio và chờ mạng chạy nền. | [Studio](https://github.com/genrang123/Noveloud/tree/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/frontend/src/features/), [thiết kế](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/DESIGN.md) |
| `storage` và `library` | `list_books`, `open_edition`, `read_page`, `save_edit`, `backup`. Kiểm tra phiên bản, khóa ghi, sao lưu, đọc theo trang và từ chối ghi trên dữ liệu đã đổi. | [Kho dự án](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/projects/store.py), [danh mục](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/projects/project_library.py), [chỉnh sửa](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/web/studio_editing.py) |
| `pipeline` | `plan`, `start`, `pause`, `continue`, `cancel`, `rerun`. Giữ phạm vi, tiến độ, lý do chưa thể chạy, kết quả từng nhóm và quyết định gửi lại. | [Luồng 5 bước](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/pipeline/workflow.py), [đánh giá trạng thái](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/web/pipeline_state.py), [production](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/web/production.py), [tác vụ](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/web/service.py) |
| `ai_client` và `prompts` | Gọi API tương thích OpenAI, xử lý SSE, kiểm tra schema, quyền gửi, thời gian chờ và token. Giữ riêng dữ liệu dùng để xác thực và JSON gửi đi. | [Chat client](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/chat/chat_client.py), [prompt](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/chat/prompt_wire.py), [kịch bản](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/pipeline/script_pipeline.py) |
| `speech` và `audio` | Quản lý tiến trình Python, giọng và model. Kiểm tra WAV, phát, tua, tạo waveform và xuất MP3/M4B. Rust quyết định file nào hợp lệ để sử dụng. | [TTS](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/speech/local_tts.py), [worker](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/speech/tts_worker.py), [audio](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/speech/audio.py), [M4B](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/speech/m4b.py) |
| `platform` | Windows Known Folders, Credential Manager, thông báo, khay hệ thống, cài và cập nhật runtime. | [Cấu hình](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/web/config.py), [bộ cài giọng](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/speech/tts_installer.py) |

Các module nghiệp vụ nhận dữ liệu và trả kết quả có kiểu rõ ràng để kiểm thử được bằng lệnh Rust ngoài giao diện. Bản thử dùng luồng nền và hàng đợi `mpsc` cho Studio, `tokio` cho cầu nối MCP, `rusqlite` với SQLite đóng gói sẵn, `serde` cho JSON, `reqwest` cho HTTP và `rodio` cho phát âm thanh. Bộ nhập EPUB/PDF nằm trong [reader-importer](../native/crates/importer/).

## 3. Quy tắc bảo toàn dữ liệu

### 3.1. Mở đúng sách và đúng phiên bản

1. Tìm thư viện theo Windows Known Folder `Documents\StoryAudiobook`, kể cả Documents được chuyển hướng qua OneDrive, hoặc đường dẫn riêng của người dùng. Giữ cách ly cấu hình từng thư viện. Không tự gom dự án cũ vào `books/`.
2. Đọc `.project-runs/catalog.sqlite3` nếu có. Phiên bản dự án 1 dùng `project.db` ở gốc. Phiên bản khác dùng `.project-runs/run-NNNNNN/project.db` và thư mục đầu ra tương ứng. Phân biệt `active` với `main`. Nếu chưa có catalog thì đọc phiên bản 1. Nếu catalog hỏng thì báo lỗi, tránh mở nhầm bản. Xem [project_runs.py](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/projects/project_runs.py).
3. Bên trong từng database, tôn trọng `volume_runs`, `active_chapters`, phạm vi chương được chọn và bản ngôn ngữ đang mở. Có trường hợp phiên bản của tập khác phiên bản dự án. Xem [volume_runs.py](https://github.com/genrang123/Noveloud/blob/44f7c1afce506fbc10953ab05a2133a32a3fe3c1/src/story_audiobook/projects/volume_runs.py).
4. Bản chỉ đọc dùng kết nối SQLite chỉ đọc, không khởi tạo catalog, chạy nâng cấp, sửa trạng thái job hay tạo chỉ mục trong dự án. Nếu SQLite cần ghi file phụ để đọc WAL thì dùng bản sao nhất quán trong thư mục thử. Không ép `immutable` lên database còn người ghi.
5. Đọc `PRAGMA user_version` và kiểm tra các bảng tùy chọn thực sự tồn tại. Ưu tiên v12, sau đó kiểm tra từng đường nâng cấp v1–v11 mà Python đang hỗ trợ. Phiên bản mới hơn hoặc dữ liệu thiếu điều kiện an toàn phải dừng trước khi ghi. Không tăng phiên bản schema chỉ vì chuyển sang Rust.

### 3.2. Ghi, sao lưu và khôi phục

- Rust giữ khóa `.project.lock` tương thích với cơ chế khóa byte trên Windows của Python, bao phủ mọi phiên bản trong một dự án. Thử cả hai chiều WebApp giữ khóa và Native giữ khóa. Nếu khóa bận, chỉ cho mở bản sao an toàn hoặc hướng dẫn đóng ứng dụng đang ghi.
- Mỗi file SQLite có một hàng đợi ghi tuần tự và kết nối đọc riêng với snapshot ngắn. Dùng WAL cho database dự án cục bộ, bật `foreign_keys` trên mỗi kết nối, bắt đầu với `synchronous=FULL` cho dữ liệu đã trả phí và `busy_timeout=5000`. Đo lại trước khi thay đổi. Tách thời gian chờ API, TTS và FFmpeg khỏi transaction.
- Giữ `project.db` làm nơi xác định kết quả đã hoàn thành. `token-usage.db` lưu thống kê riêng. Dùng ID yêu cầu để đối soát khi lỗi giữa hai lần ghi. Nếu thiếu số liệu thì đánh dấu thiếu. Lịch sử sử dụng không quyết định gửi lại API.
- `library.db` chỉ là chỉ mục có thể dựng lại từ thư viện khi cần tăng tốc. Giữ tên sách, đường dẫn, phiên bản, tiến độ tổng hợp. Bản sửa tay và dấu trang phải có nguồn lưu bền vững trong dự án. Giữ `web-settings.json`, cấu hình riêng trong dự án, cấu hình cũ trong registry theo phạm vi hiện tại và khóa API trong Windows Credential Manager theo URL chuẩn hóa.
- Trước khi chuyển thư viện, dừng ghi, đóng các tiến trình đang thay file, kiểm tra chỗ trống. Dùng SQLite Backup API cho catalog, database từng phiên bản và lịch sử token. Sao lưu cả nguồn, cấu hình, audio, mẫu giọng và file xuất liên quan. Lập danh sách kích thước và mã băm. Tránh sao chép riêng file `.db` còn WAL. Với thư mục đồng bộ, kiểm tra file đã có trên máy và tránh nhiều máy cùng ghi.
- Khôi phục thử vào thư mục khác. Chạy `integrity_check`, `foreign_key_check`, đối chiếu ID, số bản ghi, bản sửa tay, kết quả AI, file và mã băm. Chỉ chuyển thư viện mặc định sau khi mở lại và nghe thử thành công. Giữ bản cũ nguyên vẹn đến khi người dùng chủ động dọn.

### 3.3. Hợp đồng dễ sai khi đổi ngôn ngữ lập trình

| Dữ liệu | Điều phải giữ | Cách phát hiện sai |
|---|---|---|
| Văn bản | `spans.start/end` là khoảng `[start,end)` theo chỉ số ký tự Python. Rust cần ánh xạ sang byte UTF-8 trước khi cắt chuỗi. `first/last` của câu là ID tính từ 1, gồm cả hai đầu. | Ghép lại nguyên văn với tiếng Việt có dấu tổ hợp, Nhật, emoji, dấu ngoặc và xuống dòng. Kiểm tra chọn, sửa và copy đúng đoạn. |
| Kết quả đã trả phí | Giữ quy tắc tính dấu nhận diện của từng loại kết quả. `_digest` trong `script_pipeline.py` dùng SHA-256 của JSON UTF-8 có khóa sắp xếp. JSON gửi AI lại cần giữ thứ tự trường đã tối ưu. | Kiểm thử riêng byte JSON dùng để băm và thứ tự JSON gửi đi. Resume dữ liệu Python trên Rust với số lần gọi thêm bằng 0 cho nhóm hợp lệ. |
| Âm thanh | `chapter_audio_cues.start_frame/end_frame` dùng frame âm thanh theo `sample_rate` trong `chapter_audio_index`. Đổi sang giây bằng `frame / sample_rate`. Giữ mã phiên bản, dạng `peaks` và kiểm tra file khớp với chỉ mục. | Tua đầu, giữa, cuối, qua khoảng nghỉ và đoạn chỉ có dấu câu. Không highlight nhầm khi MP3 hoặc bản ngôn ngữ đã đổi. |
| Worker | Giao thức hiện tại là UTF-8 JSON Lines qua `stdin/stdout`. Một lệnh đang chờ trên mỗi worker. Các lệnh gồm `load`, `voices`, `create_voice`, `synthesize`, `synthesize_batch`, `close`. Phản hồi có `ok` và `result` hoặc thông tin lỗi. | Rust đọc riêng `stderr`, xử lý hết thời gian chờ, EOF và lỗi CUDA. ID tác vụ do Rust quản lý. Chỉ thêm sự kiện tiến độ phía Python sau khi có phiên bản giao thức tương thích. |
| Tác vụ | Giữ `studio_job`, `work`, `script_chunks`, `rerun_progress`, phạm vi production và phiên bản dữ liệu khi bắt đầu. Phân biệt Tiếp tục với Chạy lại. | Dừng giữa nhóm, mở lại, sửa câu khi job đang chạy, đổi phiên bản và thử nhận kết quả đến muộn. Từ chối kết quả đã hết hiệu lực. |

## 4. Lộ trình theo bản chạy được

Mỗi mốc kết thúc bằng một bản Windows có thể thử, trừ M0 là bộ kiểm thử đối chiếu. M3 và M4 có thể làm song song sau M2. M5 ghép hai nhánh. Các thao tác ghi trước M6 chỉ diễn ra trên dữ liệu thử.

| Mốc | Người dùng có thể làm gì sau mốc này | Phụ thuộc |
|---|---|---|
| M0 · Mốc đối chiếu | Có bộ dữ liệu mẫu, kết quả mong đợi và quy trình khôi phục | Bắt đầu |
| M1 · Reader chỉ đọc | Mở thư viện, đọc và nghe sách có sẵn trong Slint | M0 |
| M2 · Thư viện có thể ghi | Nhập sách, lưu sửa đổi, đóng và mở lại an toàn | M1 |
| M3 · TTS và xuất file | Gán giọng, tạo audio từ dự án đã phân tích, xuất MP3/M4B | M2 |
| M4 · AI và khôi phục | Phân tích, dịch theo nhóm, xem token, dừng và tiếp tục | M2 |
| M5 · Studio đầy đủ | Hoàn thành sách mới từ EPUB/PDF tới audiobook | M3, M4 |
| M6 · Beta và phát hành | Cài, nâng cấp, chuyển thư viện và quay lại khi cần | M5 |

**Tiến độ M0–M6** · Bản thử có Reader, nhập sách, sửa bản dịch Native, phiên bản, AI theo tập, TTS, MP3/M4B, MCP có giới hạn, sao lưu và bộ cài nội bộ. [Kết quả đối chiếu](../native/WEB_BASELINE.md) và [từng điều kiện nghiệm thu](../native/ACCEPTANCE.md) phân biệt bản thử với điều kiện thay WebApp. Chỉ ghi vào workspace Native, dữ liệu mẫu hoặc đích mới do người dùng chọn. Các ô sau chỉ đánh dấu khi đủ bằng chứng cho cả dòng.

### M0 · Cố định hành vi cần giữ

- [ ] Kiểm tra Rust stable MSVC x64, Cargo, Windows SDK, công cụ build Slint, FFmpeg và FFprobe. Ghi lại môi trường và phiên bản. Thử build Slint tối thiểu trên Windows, gồm máy chỉ có GPU tích hợp. Kiểm tra sớm giấy phép Slint và các phụ thuộc dự kiến phân phối.
- [x] Tạo sách tổng hợp có nhiều tập, phiên bản 1 đang là `main` nhưng bản 2 đang `active`, hai bản đọc, giọng khóa, bản dịch sửa tay, MP3 cũ, đoạn chưa dịch, nhóm đã trả phí và nhóm `uncertain`. Thêm mẫu v8, v11, v12, catalog thiếu và catalog hỏng. Dùng mẫu giả để đưa vào Git.
- [ ] Tách kết quả mong đợi từ Python cho metadata, phân đoạn, prompt, mã băm, trạng thái từng bước, token, cue và file xuất. Dùng máy chủ AI giả chỉ trong kiểm thử để đếm yêu cầu. Bản sao COTE chỉ dùng cục bộ để đo dữ liệu lớn. Không đưa nội dung sách, khóa hoặc đường dẫn cá nhân vào Git.
- [x] Chạy kiểm thử Python liên quan và ghi rõ ca nào lỗi hoặc bị bỏ qua trước khi chuyển. Đo mốc WebApp trên cùng máy và cùng sách, tách RAM trình duyệt, backend và worker.

**Nghiệm thu** · Tạo lại được bộ mẫu, so sánh cho kết quả ổn định và phục hồi được một dự án vào thư mục mới mà không gọi API trả phí.

Bộ mẫu tạo bằng [make_demo.py](../native/tools/make_demo.py), kiểm tra catalog thiếu hoặc hỏng ở [readonly.rs](../native/crates/storage/tests/readonly.rs), MP3 cũ trên bản sao và biên nhận AI ở [python_continue.rs](../native/crates/pipeline/tests/python_continue.rs). Chỉ đưa công cụ sinh mẫu và dữ liệu tham chiếu tổng hợp vào mã nguồn. [Kiểm tra 30 tệp tham chiếu](../native/crates/script/README.md) bằng tùy chọn `--check` để so sánh với Python mà không thay đổi tệp gốc. Lần chạy lại 24 tệp kiểm thử M0 có 557 ca đạt, hai ca symlink thiếu quyền. Đã kiểm tra riêng junction Windows bằng Rust.

### M1 · Slint, Library, Reader và phát audio chỉ đọc

- [x] Khởi tạo `native/Cargo.toml`, cửa sổ Slint, theme, font, điều hướng bàn phím, ngôn ngữ Việt/Anh và bố cục Studio bốn cột. Thử danh sách đoạn hiển thị theo vùng nhìn thấy trước khi làm các màn hình còn lại.
- [x] Mở thư viện và phiên bản bằng `rusqlite` chỉ đọc. Chuyển tập và bản ngôn ngữ, hiển thị nguyên tác và bản dịch, trạng thái cần duyệt và bản xuất cũ. Làm thử nhập liệu IME trong bộ nhớ, chưa lưu vào sách.
- [ ] Phát MP3 có sẵn, tua từ waveform, nhấp đoạn để nghe và cuộn theo cue. Thử văn bản dài 320.000 ký tự, chọn và copy xuyên nhiều đoạn, font CJK, DPI 100–200%, phím tắt và chế độ giảm chuyển động.

**Bằng chứng M1** · [Thử IME trong bộ nhớ](../native/crates/app/src/tests.rs) dùng bộ gõ và clipboard mô phỏng của Slint. [Kiểm tra thư viện](../native/crates/storage/tests/readonly.rs) đối chiếu bản đọc và dữ liệu mẫu. Còn phải thử trên thiết bị thật với bộ gõ Windows, trình đọc màn hình và nhiều màn hình.

**Nghiệm thu** · Mở đúng sách và phiên bản như Python, không thay đổi nguồn, không khởi chạy Python hay máy chủ HTTP, không gọi AI. So sánh thời gian mở, RAM và độ trễ với bảng mục tiêu ở mục 6. Nếu chọn văn bản, IME hoặc highlight chưa đạt, xử lý ngay ở M1 trước khi nhân rộng giao diện.

### M2 · Ghi SQLite, nhập sách và chỉnh sửa

**Giới hạn ghi** · [Try-Editor.cmd](../native/Try-Editor.cmd) mở sách mẫu. Studio cũng quản lý phiên bản của sách mới do Native tạo và sửa bản dịch vừa phân tích trong Books riêng. Đã thử nhập EPUB/PDF/TXT, thêm tập nhiều định dạng, khóa chéo với Python, ghi tuần tự, từ chối sửa cũ, khôi phục WAL trên bản sao, sao lưu cả workspace, nâng bản sao v8/v11 lên v12 và lưu trữ MP3 mẫu. Đã thêm kiểm tra thư mục phiên bản mất catalog và cờ phiên bản sai, bao gồm trường hợp junction mất đích. Studio giữ thư viện WebApp ở chế độ chỉ đọc. Trong [quy trình chuyển thư viện](../native/WEBAPP-CUTOVER.md#các-luồng-cần-giữ), Rust xác minh bản dự phòng và nâng cấp một bản làm việc riêng. Native có thể ghi vào phiên bản đang dùng trong bản làm việc này. Mô phỏng `SQLITE_FULL` bằng giới hạn số trang trên bản sao đã xác nhận rollback và lưu lại thành công. Kiểm thử hết dung lượng vật lý, mất điện và đối chiếu đầy đủ khi đưa sách sản xuất sang Native vẫn còn mở.

- [ ] Thực hiện khóa dự án, hàng đợi ghi, sao lưu và nâng cấp trên bản sao. Xử lý thư viện tùy chỉnh, đường dẫn Unicode, khóa bận, hết dung lượng, liên kết thư mục và lỗi khi thêm tập. Tách chỉ mục thư viện có thể dựng lại khỏi dữ liệu gốc.
- [x] Nhập EPUB và PDF có lớp chữ, giữ nguồn và ảnh bìa, kiểm tra thứ tự chương, mã ngôn ngữ, xác nhận nguồn và lựa chọn bản đọc. Tái sử dụng văn bản đã lưu khi mở dự án cũ để giữ nguyên các vị trí phân đoạn.
- [x] Lưu câu sửa tay, chọn giữ bản sửa hoặc nhận bản dịch mới, đánh dấu đúng audio cần tạo lại. Thử đổi bản đọc, chương, vai, giọng và dấu trang. Giữ bảo vệ phiên bản cũ khi có hai thao tác cùng sửa.

**Nghiệm thu** · Ngắt giữa lúc ghi, nâng cấp và thêm tập rồi mở lại. Kiểm tra tính toàn vẹn, đối chiếu mọi ID và bản sửa. Thử WebApp mở bản sao mà Native đã ghi nếu schema tương thích. Rút quyền ghi khi không bảo đảm khôi phục được.

**Bản 26** · [Kiểm thử phục hồi chéo](../native/crates/app/tests/migration.rs) đã đối chiếu thư viện giả v8/v11/v12 sau khi khôi phục riêng và nâng cấp trên bản sao. Python và Native mở lại được dự án hai tập, bản chính 1, bản đang dùng 2, bản sửa tay, giọng đã khóa, MP3 có chỉ mục và lịch sử token. Hai chương chưa rõ kết quả vẫn bị chặn. Chưa nghiệm thu chuyển thư viện thật sang chế độ ghi.

**Thử với sách dài** · [Kiểm tra chuyển thư viện](../native/crates/app/tests/migration_large.rs) tạo chương 330.000 ký tự và 10.000 đoạn. Đã thử hủy trước khi công bố, mở lại, giữ 100 bản sửa tay, đối chiếu ID, xử lý Unicode và kiểm tra nguyên trạng thư viện nguồn. Đây là dữ liệu tổng hợp. Điều kiện đối chiếu thư viện sản xuất vẫn còn mở.

### M3 · TTS cục bộ, phân vai và xuất audio

- [x] Rust chạy `tts_worker.py` hiện có ở chế độ ẩn cửa sổ, tải model khi cần, tái sử dụng giữa các chương và đóng toàn bộ tiến trình con khi thoát. Worker chỉ có nhiệm vụ xử lý giọng và tạo file tạm. Rust xác minh kết quả rồi ghi trạng thái SQLite.
- [ ] Bắt đầu với VieNeu tiếng Việt và Kokoro tiếng Anh trên CPU. Sau đó thêm OmniVoice, eSpeak NG và Supertonic 3. Kiểm tra CUDA trên phần cứng hỗ trợ, giọng đúng ngôn ngữ, khóa vai, một giọng cho cả sách, mẫu cảm xúc, nhập và xóa preset đang dùng. Tái sử dụng model đã có khi tương thích.
- [ ] Đối chiếu khoảng nghỉ, chuẩn hóa lời đọc, WAV, waveform, cue và bản xuất với Python. Giữ xử lý kana cho tiếng Nhật ở bước phát âm. Ghép MP3 và M4B có mục lục, metadata, ảnh bìa. Xác minh file tạm và chuyển sang file đích an toàn trước khi công nhận kết quả mới.

**Nghiệm thu** · Từ dự án đã phân tích, xuất được audio nguyên tác và bản dịch bằng worker thật. Dùng FFprobe kiểm tra thời lượng, chương, codec và giải mã toàn file. Dừng worker giữa batch, mô phỏng lỗi GPU và hết dung lượng. Giao diện vẫn phản hồi, bản xuất cũ còn truy cập được và đoạn hợp lệ được dùng lại.

**Đã chạy** · eSpeak NG và VieNeu CPU, VieNeu CUDA, OmniVoice CPU và CUDA, bộ chuyển kana cục bộ, phân vai, kiểm tra giọng đang dùng và xuất bằng FFmpeg. Đã đọc 48 câu tiếng Anh, 6.739 ký tự trong 12 lượt trên mỗi bộ đọc CPU. Kokoro tạo 367,112 giây audio và Supertonic tạo 417,958 giây. Mỗi bộ dùng lại một tiến trình. Đã tạo giọng và tổng hợp bằng OmniVoice CPU trong môi trường phát triển. Cần kiểm tra sách dài, nghe duyệt phát âm, thử lại trên bản cài sạch và trên máy có GPU tích hợp. Nhịp đọc theo câu, đổi vai và đoạn văn đã có kiểm thử đối chiếu Python.

### M4 · API AI, kịch bản, dịch và phục hồi

- [x] Chuyển cài đặt AI, Credential Manager, xác nhận đích gửi và bản ngôn ngữ. Đối chiếu HTTP thường và SSE, `max_tokens=131072` kể cả thử kết nối, schema, thời gian chờ và cách xử lý lỗi. Giữ nguyên kiểm tra quyền trước khi gửi nội dung sách.
- [ ] Chuyển quét toàn tập, phân tích chương, mã nhân vật, người nghe, POV, đối chiếu nhân vật tạm, sửa kết quả và dịch trực tiếp. Giữ giới hạn ngữ cảnh, thứ tự prompt đã tối ưu, tối đa 50 đoạn mỗi nhóm và quy tắc giữ nguyên đoạn. Các nhóm trong cùng chương chạy tuần tự. Cho phép chạy song song các chương độc lập.
- [ ] Tái hiện `Continue`, `single`, `from_phase`, `rerun_all`. Lưu ý định trước thao tác có thể tính phí, lưu kết quả hợp lệ trước khi chuyển nhóm. Lỗi chắc chắn chưa gửi mới được tự thử lại theo chính sách hiện tại. Yêu cầu có thể đã gửi mà thiếu kết quả chuyển sang `uncertain`, cần xác nhận dùng một lần trước khi gửi lại. Không tự thử lại lỗi HTTP.
- [ ] Giữ kết quả cũ khi chạy lại chưa hoàn chỉnh, bảo vệ bản sửa tay và checkpoint. Nhóm các job tiếp tục theo `production_id`, tách lần chạy lại chủ động. Đối soát số request, token thiếu, token cache nằm trong input và reasoning nằm trong output.

**Nghiệm thu** · Phát lại cùng phản hồi giả trên Python và Rust. Kiểm tra phân đoạn, vai, bản dịch, lỗi sửa được, lịch sử và số lần gọi. Mất kết nối sau gửi, dừng ngang khi lưu và mở lại đều không tự gửi thêm request đã trả phí hoặc chưa rõ kết quả. Đọc nguyên tác có số request dịch bằng 0.

**Đã chạy ngoại tuyến** · Máy chủ giả kiểm tra HTTP/SSE, biên nhận, mất kết nối và cấp phép gửi lại một lần. Có quét chung nhiều chương, chỉ phân tích, tiếp tục, dịch lại, phân tích lại và chạy lại toàn bộ trên sách mới. Đã thêm chia phần quét sách dài theo ngân sách 96 KiB, kiểm tra bằng chứng theo từng phần và bảo vệ lượt gửi cũ. Lịch sử phân biệt lần thử và yêu cầu đã gửi, lưu mã HTTP, loại lỗi và thời gian khi có dữ liệu. Kiểm tra biên nhận Python v11/v12 chỉ đọc. Sau bản 24, mã nguồn chặn biên nhận dịch thiếu kết quả, lệch mã băm, sai biên hoặc đứt quãng. [Thử tiếp tục ngoại tuyến](../native/crates/pipeline/README.md#offline-preview-after-an-interrupted-batch) đã mở rộng từ 65 lên 135 đoạn, đối chiếu ba nhóm còn thiếu và bản sửa tay tại biên giữa các nhóm. Studio có thể tiếp tục từng nhóm đã kiểm tra sau xác nhận riêng. Khi hoàn tất, người dùng có thể xuất TXT hoặc điền câu còn thiếu vào bản sao Native. Bài thử dùng máy chủ giả, giữ bản dịch sửa tay và không ghi ngược vào thư viện Python. Đối với phân tích Native, AI có thể chọn bên sở hữu câu nằm giữa lời thoại và lời kể sau xác nhận bổ sung.

**Bản 27** · [Sửa vai trong Rust](../native/crates/ai/src/repair.rs) cho phản hồi phân tích có POV cố định. Khi phát hiện lỗi người nói hoặc người nghe có thể sửa riêng, Studio lưu bản nháp và hỏi trước khi gửi thêm. Phạm vi sửa giới hạn ở ba trường vai. Lần sửa có biên nhận riêng và được kiểm tra lại trên toàn bộ chương. [Bộ đọc JSON](../native/crates/ai/src/syntax.rs) tự xử lý hai lỗi dấu phẩy thường gặp trên máy. Các trường hợp khác như sai bằng chứng, sai biên cần lựa chọn hoặc bản nháp từ Python vẫn chưa có luồng sửa tương đương.

**Bản 28** · Studio đã thử cấu hình API, cất và xóa khóa thử qua Windows Credential Manager, kết nối HTTP/SSE với máy chủ giả và dịch đồng thời hai chương sau khi đối chiếu nhân vật theo thứ tự. Sửa bằng chứng giới hạn ở từng dòng với tổng tối đa bốn câu nguồn. [Tiếp tục trên bản sao](../native/WEBAPP-CUTOVER.md#các-luồng-cần-giữ) xác minh bản dịch Python v11/v12 có phần đầu liên tục và chỉ gửi một nhóm mỗi lần duyệt. Có thể xuất chương ra TXT mới. Chưa ghi ngược về Python, chưa xử lý bản nháp sửa lỗi Python hoặc biên đoạn nhập nhằng.

### M5 · Studio hoàn chỉnh

- [ ] Ghép luồng Phân tích → Dịch → Gán giọng → Tạo audio → Ghép audio. Hỗ trợ chạy tự động, từng bước, chạy lại đúng phạm vi, tạm dừng, hủy, tiếp tục, kiểm tra điều kiện và xem tiến độ, lỗi, token theo từng lần chạy.
- [ ] Hoàn thiện cài đặt, quản lý thư viện, bộ giọng, nghe thử câu vừa sửa, so sánh bản dịch, gán giọng bằng AI hoặc cục bộ, xuất văn bản và audio. Chạy thử bản nguyên tác, bản dịch và hai ngôn ngữ trong một dự án. Kiểm tra cả 14 mã đầu ra và hai ngôn ngữ giao diện.
- [x] [Đối chiếu luồng WebApp và liệt kê chênh lệch](../native/WEBAPP-CUTOVER.md) cho `web/service.py`, `web/studio_editing.py`, `web/pipeline_state.py`, `web/production.py`, `web/m4b_export.py` và `mcp_server.py`. [Adapter Native](../native/crates/bridge/README.md) dùng `stdio` và named pipe trong tài khoản Windows. Quyền đọc văn bản và điều khiển tách riêng. Lệnh điều khiển giới hạn ở tác vụ cục bộ.

**Nghiệm thu** · Chạy trọn quy trình với sách mẫu, AI giả và TTS thật trên máy sạch. Mở lại sau khi đóng ứng dụng và sau khi ngắt tiến trình. So khớp dữ liệu đã lưu, phạm vi chạy và bản xuất. Người kiểm thử nghe duyệt mẫu, kiểm tra phân vai, dịch, bàn phím, IME và công cụ đọc màn hình.

**Đã ghép** · Studio có luồng từ tệp mới đến sách đã dịch và M4B, phát mẫu không cần Python, lịch sử token, kiểm tra model và MCP đọc metadata. Quyền đọc văn bản riêng giới hạn theo sách và bản đọc. Adapter và Studio cần cấp quyền riêng để tạm dừng và tiếp tục đúng tác vụ. Tạo hoặc ghép audio cục bộ cần thêm xác nhận trong Studio. Reader cho xem hồ sơ nhân vật trên sách cũ và sửa tên, bí danh, giới tính, đặc điểm trên sách Native đã phân tích ở phiên bản đầu tiên. Có gộp hai hồ sơ sau xác nhận, đổi người nói, người nghe, người kể theo đoạn hoặc chương, chọn cảm xúc và khoảng nghỉ riêng cho bản đọc. Bản 26 cho phép chép bản dịch sửa tay trên máy khi chạy lại cùng tệp và cặp ngôn ngữ. Lệch biên đoạn dừng lưu sách mới. Đã thêm quy tắc xưng hô một chiều cho cặp đang mở theo mặc định, mốc và đoạn. Đã mở rộng sang cảnh nhiều đoạn và chỉnh khoảng nghỉ giữa các cụm lời đọc trong đoạn. Có thể nạp bộ nhiều tập, chép sửa đổi vai từng đoạn, giọng đã khóa và quy tắc đã duyệt. Chỉ gửi từ xưng hô cho API dịch khi được chọn riêng. Gợi ý giọng AI chỉ cập nhật bản nháp cho vai trống. Ngôi kể toàn chương chỉ chuyển khi có dấu xác nhận sửa tay và danh tính vẫn khớp. Còn thiếu đề xuất quy tắc xưng hô tự động, xử lý bản nháp Python bị từ chối và đối chiếu từng tình huống nhập nhằng.

### M6 · Phát hành cho người dùng phổ thông

- [x] Bộ cài EXE tương tác yêu cầu chọn một hoặc nhiều model TTS, báo có thể cài thêm sau. Studio có cửa sổ tải và cài các bộ đọc CPU trong Cài đặt, kiểm tra cục bộ và sửa các bộ đã chọn.
- [ ] Đóng gói bằng Inno Setup cho Windows x64 theo tài khoản người dùng. Kèm runtime cần thiết và bản FFmpeg/FFprobe được phép phân phối. Tải bộ giọng theo nhu cầu, hiển thị dung lượng, kiểm tra CPU/GPU, hỗ trợ tải tiếp, xác minh mã băm và sửa gói lỗi. Kiểm tra điều khoản của Slint, model, giọng, font, FFmpeg và giấy phép dự án trước khi phát hành.
- [ ] Trình hướng dẫn lần đầu gồm chọn ngôn ngữ, tải giọng tương thích, nghe thử, cấu hình AI khi cần và tạo sách thử. Không yêu cầu terminal, Python hệ thống hay sửa `PATH`. Khay hệ thống cho phép xem tác vụ, quay lại Studio và thoát an toàn. Tránh mở hai bản ghi cùng dự án.
- [ ] Chuẩn bị bản thử nội bộ, beta giới hạn trên bản sao thư viện, sau đó mới phát hành ổn định. Thử cài sạch, nâng cấp, gỡ giữ thư viện, khôi phục trên Windows x64, máy CPU và máy có GPU NVIDIA. Ký bộ cài và xác minh chữ ký bản cập nhật trước khi áp dụng. Hoãn cập nhật khi có tác vụ đang chạy.
- [ ] Phát hành qua GitHub Releases khi có quyết định phát hành. Cập nhật landing page, README, hướng dẫn sao lưu, khôi phục và xử lý lỗi. Duy trì bản WebApp tương thích cuối cùng trong giai đoạn chuyển tiếp. Quyết định ngừng hỗ trợ WebApp sau khi đã xác nhận đủ tính năng, dữ liệu và MCP.

**Đã thử nội bộ** · [Bản 32](../native/ACCEPTANCE.md#studio--m6-internal-32) có bộ cài và ZIP Windows x64. Setup chỉ hỏi một thư mục gốc. Bản cài mới đặt chương trình trong `App`, sách, dữ liệu và model TTS trong `Data`. Nâng cấp tại chỗ giữ các vị trí đã đăng ký. Đổi đường dẫn giữ nguyên dữ liệu ở vị trí cũ. Có thể bật hoặc tắt lối tắt Desktop ở bước chọn thư mục và bước xác nhận. Setup dùng chung thành phần Slint với Studio. Inno xử lý cài tệp và gỡ ứng dụng. Setup mở bằng tiếng Anh, có danh sách 14 ngôn ngữ. Trình gỡ Slint dùng lại lựa chọn đã lưu. Thư mục gốc có một lối tắt Uninstall. Bản cài mới dùng thư mục `App\Maintenance`, nâng cấp giữ nhật ký cũ và ẩn các tệp kỹ thuật. Cài model, xem tiến độ, hủy, thử lại và chọn cài sau trong cùng cửa sổ Setup. Trình quản lý model mở riêng khi người dùng gọi từ Studio hoặc Start. Tooltip phân biệt ngôn ngữ đọc trong Studio với model gốc và ghi cấu hình dự trù cho từng bộ đọc. Đã kiểm tra màu chữ ô đường dẫn, chuyển ngôn ngữ, lựa chọn model, mã băm và khởi động từ ZIP. Cần thử cài đầy đủ trên máy sạch, ký và hoàn thành rà soát giấy phép trước phát hành.

**Nghiệm thu** · Người dùng thử trên máy sạch mở Studio từ Desktop và có thể nghe được sách mẫu mà không cần công cụ lập trình. Cập nhật lỗi vẫn mở lại được phiên bản trước với dữ liệu tương thích. Gỡ ứng dụng giữ lại sách, bản dịch, mẫu giọng và audio.

## 5. Đối chiếu tự động và thử lỗi

Các bài Python dưới đây là mốc hành vi để viết kiểm thử Rust tương ứng. Các bài kiểm giao diện trình duyệt vẫn bảo vệ WebApp trong giai đoạn chuyển tiếp. Bản Native cần có kiểm thử riêng ở mức lệnh, giao diện Slint và thao tác Windows.

| Chức năng | Bộ kiểm thử tham chiếu trong `tests/` | Trường hợp phải chứng minh |
|---|---|---|
| Thư viện và khóa | `test_project_runs.py`, `test_volume_runs.py`, `test_read_snapshot_regression.py`, `test_series_store.py` | Nhiều phiên bản, khóa chéo, symlink, junction, lỗi khi thêm hoặc xóa |
| Nhập và sửa sách | `test_importers.py`, `test_studio_editions.py`, `test_studio_sentence_editing_and_voices.py` | Nguồn Unicode, ngôn ngữ gốc, xung đột sửa, dữ liệu cũ |
| Giọng đọc | `test_tts_installer.py`, `test_omni_grouped_worker.py`, `test_voice_policy.py`, `test_local_pause_cancellation.py` | Cài thiếu, mất worker, sai ngôn ngữ, khóa giọng và dừng giữa batch |
| AI và token | `test_chat_client.py`, `test_prompt_wire.py`, `test_script_pipeline.py`, `test_script_repair.py`, `test_usage_history.py` | Khớp đầu vào, thứ tự trường, schema, nhóm, phân vai và số liệu thiếu |
| Phục hồi | `test_request_recovery.py`, `test_rerun_progress.py`, `test_production_history.py`, `test_web_run_recovery.py` | Phân biệt lỗi trước và sau gửi, tiếp tục không tính phí trùng, chạy lại có chủ đích |
| Phát và xuất | `test_audio_freshness_contract.py`, `test_mp3_timing.py`, `test_m4b.py`, `test_edition_exports_and_media.py` | Tua đúng cue, không lẫn bản đọc, hỏng audio, M4B đúng mục lục |

Trong Cargo workspace, chạy `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` và `cargo test --workspace --locked` từ `native/`. Thêm kiểm thử Windows chạy worker và FFmpeg thật. Ghi lại test bỏ qua và lý do. [Báo cáo WebApp 0.1.1](RELEASE_READINESS.md) ghi nhận hai bài symlink từng thiếu quyền trên Windows. Kiểm tra lại trên máy có quyền phù hợp và thực hiện ca tương đương cho Rust trước khi kết luận an toàn.

## 6. Mục tiêu đo và điều kiện chuyển hẳn

Các con số dưới đây là mục tiêu ban đầu cho M1, chưa phải kết quả đo. Ghi cấu hình máy, phiên bản Windows, kích thước sách, trạng thái cache và số lần đo. Dùng bản build release, đo ít nhất năm lần khởi động, tách lần đầu với các lần tiếp theo. Ghi riêng RAM của Studio, worker và VRAM để tránh quy hiệu năng model cho giao diện.

| Chỉ số | Mục tiêu ban đầu |
|---|---|
| Mở tới Library dùng được, mở lại dự án lớn | Mỗi thao tác dưới 2 giây trên máy tham chiếu |
| RAM khi chưa chạy TTS | Library dưới 150 MB, Reader dưới 250 MB |
| Độ trễ giao diện | P95 dưới 100 ms cho thao tác cục bộ, mục tiêu cuộn 60 FPS trên màn hình 60 Hz |
| Khi chỉ mở thư viện hoặc phát MP3 có sẵn | 0 tiến trình Python do ứng dụng khởi chạy, 0 cổng lắng nghe của Studio, 0 lời gọi AI |
| Bảo toàn dữ liệu và chi phí | 0 bản sửa bị mất, 0 request chưa rõ kết quả tự gửi lại, 0 bản xuất cũ được gắn nhãn mới |

**Tách mã nguồn ở bản 30** · Studio và bộ cài đã build được từ thư mục `native/` riêng. Tệp worker, thư viện phụ trợ TTS và audio kiểm thử đều có trong Git. Giữ nhánh cục bộ `archive/webapp-before-native-29b` để khôi phục mã WebApp. Bộ đối chiếu Python có thể chạy ngoài cây mã chính theo [hướng dẫn](../native/README.md#môi-trường-kiểm-thử-tương-thích). Kho Git không lưu thư viện người dùng, model hay nhật ký API. Phải sao lưu các dữ liệu này riêng khi chuyển.

**Bản 31 và 32** · Đã thử chép cảm xúc có dấu sửa tay và khoảng nghỉ theo đúng bản đọc, kiểm tra lời dịch tại mốc bên trong đoạn. Đã thử kiểm tra lại một bản nháp dịch Python đang chờ ngay sau các nhóm có biên nhận hợp lệ. Nhóm hợp lệ được dùng lại tại máy. Mỗi lượt gửi tiếp vẫn cần xác nhận riêng. [Bảng đối chiếu](../native/WEBAPP-CUTOVER.md) phân biệt các luồng đã thử, các trường hợp Native chủ động chặn và những phần chưa kiểm chứng.

**Quyết định chuyển hẳn** · Chỉ chuyển mặc định sang Native sau khi M1–M6 có bằng chứng kiểm thử, không còn lỗi mất dữ liệu, sai phiên bản, gửi AI ngoài ý muốn hoặc hỏng khôi phục. Nếu chưa đạt, giữ WebApp đang dùng, ghi rõ tính năng còn thiếu và tiếp tục thử trên bản sao.

**Khi cần quay lại** · Dừng tác vụ, lưu trạng thái và sao lưu riêng mọi thay đổi phát sinh từ Native. Ưu tiên quay lại bản ứng dụng trước với dữ liệu hiện tại nếu đã thử tương thích hai chiều. Nếu schema hoặc file không tương thích, phục hồi bản sao đã kiểm chứng sang thư mục khác rồi mở bằng phiên bản tương ứng. Đối soát phần việc mới và trạng thái yêu cầu đã gửi trước khi cho tiếp tục. Không ghi đè thư viện mới hoặc tự gửi lại yêu cầu do bản sao cũ thiếu lịch sử.

## 7. Ba bước khởi đầu đã thực hiện

1. **Bộ dữ liệu đối chiếu** · Tạo thư viện giả và kết quả mong đợi từ Python, kiểm tra khôi phục độc lập. Chốt tập ca đại diện cho phiên bản, Unicode, audio và yêu cầu chưa rõ kết quả.
2. **Cửa sổ Native và thư viện chỉ đọc** · Tạo workspace Rust + Slint, mở đúng dự án và phiên bản. Kiểm tra không ghi file, không mở cổng và không gọi AI.
3. **Reader và audio** · Hiển thị theo trang, chọn và sao chép văn bản, đổi bản đọc, tua theo waveform, highlight đúng câu. Ghi số đo M1 và quyết định cách triển khai trình đọc trước khi bật ghi SQLite.

Tiếp tục nghiệm thu theo [bảng chênh lệch](../native/ACCEPTANCE.md). Duy trì WebApp cho tới khi đủ điều kiện chuyển hẳn ở mục 6.
