# Hướng dẫn nâng cao StoryAudiobook

Tài liệu này gom hướng dẫn cài đặt trên Windows cho bản web cục bộ, chuyển đổi và mở lại sách từ bản EXE cũ, quản lý thư viện nhiều tập và phiên bản, cơ chế phân vai/xưng hô, cấu hình AI/TTS/FFmpeg chi tiết, thống kê token, log lỗi, cách chạy từ mã nguồn và mẫu đối chiếu trên máy phát triển. Để xem hướng dẫn sử dụng nhanh, đọc [README.md](../README.md).

<a id="cai-dat-ban-dau"></a>
## Cài đặt và thiết lập ban đầu trên Windows

Để mở dự án cũ hoặc nghe lại MP3 đã tạo, bạn chỉ cần môi trường Python chạy máy chủ web cục bộ — không cần máy chủ AI và cũng không cần mô hình giọng.

Để tạo sách nói mới, máy cần đủ bốn thành phần:

1. **Python `>= 3.11`** bản x64 (khuyến nghị 3.11 hoặc 3.12) để chạy máy chủ web cục bộ (phụ thuộc runtime gồm `fastapi>=0.115,<1`, `uvicorn>=0.32,<1`, `pypdf>=6.21.4,<7`; không còn `PySide6`, `PySide6-Fluent-Widgets` hay `PyInstaller`, và gói đã dựng sẵn tài nguyên React 19 / Tailwind CSS chạy offline hoàn toàn không cần Node.js hay npm).
2. **FFmpeg** có bộ mã hóa `libmp3lame` nằm trong `PATH`.
3. **Địa chỉ máy chủ chat tương thích OpenAI** (ví dụ `http://127.0.0.1:8000/v1`), tên mô hình và khóa API nếu máy chủ yêu cầu. **Lưu ý tương thích khi thiết lập lần đầu:** mọi yêu cầu chat — **kể cả `Thử kết nối AI`** — đều gửi `max_tokens: 131072`; bước quét trước (*pre-scan*) gửi toàn bộ nội dung tập và các bước chương gửi nguyên chương. Máy chủ và mô hình phải hỗ trợ mức trần `131072` cùng kích thước văn bản nguồn thực tế vì ứng dụng **không tự chia nhỏ ngầm** và **không tự gửi lại** yêu cầu chưa rõ kết quả.
4. **Bộ đọc giọng cục bộ.** Khi chọn giọng cho một vai, bấm nút cài nếu Studio báo thiếu bộ đọc. Bạn cũng có thể chọn bộ đọc rồi cài trong **Cài đặt → Giọng đọc & FFmpeg**. Cần Internet cho lần cài đầu. Nếu đã có bộ đọc trong `runtime/`, Studio có thể dùng lại.

### Lưu cấu hình web, nhận bộ giọng và kiểm tra từng phần

Sau khi khởi chạy máy chủ web (`python -m story_audiobook` hoặc `story-audiobook`) và mở `http://127.0.0.1:8765`, bấm biểu tượng **Cài đặt** ở chân cột trái (hoặc truy cập trực tiếp `#settings` / `#settings/tts`, rồi bấm **Quay lại Studio** để về lại màn hình làm việc) để cấu hình qua 3 thẻ **Kết nối AI**, **Giọng đọc & FFmpeg** và **Trạng thái & Token**:

- **Tệp cấu hình web (`<library_dir>/web-settings.json`):** Lưu các tùy chọn chung (địa chỉ máy chủ mặc định, mô hình, đường dẫn bộ đọc TTS, thiết bị `cpu`/`cuda`, tùy chọn AI mặc định cho dự án mới). Tệp JSON này **không chứa khóa API**. Nếu tệp bị hỏng định dạng JSON/UTF-8 hoặc thiếu mục `"settings"`, lệnh khởi chạy sẽ dừng kèm thông báo chẩn đoán ngắn gọn chỉ rõ đường dẫn tệp (không in traceback và không ghi đè tệp gốc) để bạn sửa hoặc đổi tên/di chuyển rồi khởi chạy lại.
- **Khóa API trong Windows Credential Manager:** Khóa API được lưu và đọc lại trực tiếp từ Windows Credential Manager theo **URL máy chủ đã chuẩn hoá**; khóa không ghi vào `web-settings.json` và không ghi vào thư mục dự án. Form có tùy chọn **Xóa khóa API đã lưu** khi cần gỡ khóa cũ.
- **Thiết lập theo dự án và mặc định:** Trong thẻ **Kết nối AI**, bạn chọn phạm vi **Dự án hiện tại** (lưu riêng trong SQLite `project.db`) hoặc **Mặc định toàn máy** (`<library_dir>/web-settings.json`), kèm hộp kiểm **Đồng thời lưu làm mặc định cho dự án mới**.
- **Tách nút dò bộ giọng và nút thử từng phần:** Thẻ **Giọng đọc & FFmpeg** tách riêng nút **Tự nhận diện** (quét thư mục bộ giọng bạn nhập) và **Điền theo runtime mặc định** (tự tìm trong `runtime/` cạnh mã nguồn) khỏi các nút kiểm tra độc lập **Thử kết nối AI**, **Kiểm tra bộ đọc**, **Kiểm tra FFmpeg** và nút **Lưu cài đặt**. Mỗi bộ đọc nhớ riêng đường dẫn, thiết bị (`cpu` mặc định, hoặc `cuda` nếu máy hỗ trợ) và bộ nhớ đệm Hugging Face (`HF cache` cho VieNeu).

Tệp PDF nhập vào phải có lớp văn bản; ứng dụng không OCR ảnh và không mở PDF mã hóa.

### Bộ đọc giọng và thư mục mô hình

Để đọc tiếng Việt, mở **Gán giọng** cạnh tên nhân vật. Nếu thấy **Cài VieNeu**, bấm một lần và đợi danh sách giọng xuất hiện ngay trong hộp thoại. Chọn giọng, rồi bấm **Lưu giọng**. Studio hiện tiến độ tải và kiểm tra mô hình trên máy trước khi cho chọn giọng. Các tệp cài tự động nằm trong `.tts-runtime` của thư viện đang mở.

Nếu dùng bộ đọc khác, chọn bộ đọc trong **trang Cài đặt → Giọng đọc & FFmpeg** (`#settings/tts`). Thẻ này nạp trước danh sách giọng sẵn có chỉ bằng metadata (không tự nạp mô hình TTS hay tự tạo/phát audio); với **VieNeu** và **Kokoro**, bạn có thể duyệt danh sách và chỉ bấm **Nghe thử** khi muốn nghe mẫu giọng. Gói cài Kokoro dùng CPU và có giọng cho tiếng Anh và tiếng Trung. Với **OmniVoice**, bạn có thể dùng **Thêm giọng** (hoặc **Thêm nhiều giọng**) ngay trong **trang Cài đặt → Giọng đọc & FFmpeg** — hay bấm **Thêm giọng** từ hộp chọn **Gán giọng / Đổi giọng** — cũng như xem chi tiết, **Nghe thử**, **Sửa giọng** và **Xóa giọng** trong `omnivoice-voices/`.

| Bộ đọc | Thành phần cần có trên máy | Đường dẫn tự nhận trong `runtime/` | Ghi chú |
| --- | --- | --- | --- |
| VieNeu v3 Turbo | Môi trường cài `vieneu`, thư mục snapshot và thư mục Hugging Face cache của snapshot. | `runtime/venv/Scripts/python.exe` và snapshot từ `runtime/models/models--pnnbao-ump--VieNeu-TTS-v3-Turbo/refs/main` | Chỉ hỗ trợ tiếng Việt (`vi`). Đã kiểm chứng nạp được 25 giọng tiếng Việt và tạo WAV trên CPU với `vieneu` 3.8.4 qua worker TTS cục bộ. |
| Kokoro | Môi trường cài `sherpa-onnx` và bộ [Kokoro ONNX](https://k2-fsa.github.io/sherpa/onnx/tts/pretrained_models/kokoro.html) có giọng và dữ liệu phát âm cho ngôn ngữ cần đọc. | `runtime/kokoro/Scripts/python.exe` và `runtime/models/Kokoro` | Hỗ trợ tiếng Anh (`en`) và Quan thoại (`zh`). |
| eSpeak NG 1.52.0 (Formant) | Thư mục chứa `espeak-ng` và `espeak-ng-data` (có thể cài tự động từ bản MSI ghim `1.52.0` trên Windows x64 trong Cài đặt). | `runtime/models/eSpeakNG` (hoặc `.tts-runtime/models/eSpeakNG`) | Chạy thuần CPU ngoại tuyến cho **13 bản ngôn ngữ**: `en`, `zh`, `ja`, `ko`, `fr`, `de`, `es`, `it`, `pt`, `ru`, `hi`, `th`, `id`. Với tiếng Nhật (`ja`), khung đọc và tệp xuất vẫn giữ nguyên kanji; khi eSpeak NG tổng hợp âm thanh, ứng dụng tự chuyển kanji → kana cục bộ bằng `pykakasi` (không cần người dùng xử lý trước; tên riêng hoặc cách đọc hiếm vẫn nên nghe duyệt). |
| OmniVoice | Môi trường cài `omnivoice==0.2.1`, PyTorch và snapshot [k2-fsa/OmniVoice](https://huggingface.co/k2-fsa/OmniVoice) gồm cả `audio_tokenizer/`. Không cần HF cache hay Whisper. | `runtime/omnivoice/Scripts/python.exe` và `runtime/models/OmniVoice` | Tùy chọn cho bất kỳ bản nào trong 14 ngôn ngữ đích **khi thư mục `omnivoice-voices/` có giọng mẫu gắn đúng ngôn ngữ đó**. Không tự thay bằng giọng của ngôn ngữ khác. |
| Supertonic 3 | Môi trường cài `supertonic` và trọng số ONNX đã ghim. | `runtime/supertonic/Scripts/python.exe` và `runtime/models/Supertonic3` | Chạy cục bộ trên CPU **chỉ cho tiếng Anh (`en`)** với 10 giọng gốc `F1–F5`, `M1–M5`; tuân thủ giấy phép OpenRAIL mục (e) công bố âm thanh do máy tạo. |

## Chuyển từ bản EXE cũ và chạy máy chủ web cục bộ

### Lệnh khởi chạy và bảo mật loopback

Ứng dụng chỉ chạy dưới dạng máy chủ web cục bộ trên `127.0.0.1` (không mở ra mạng LAN hay Internet):

```powershell
.venv\Scripts\python -m story_audiobook
```

Các lệnh tương đương:

```powershell
.venv\Scripts\story-audiobook
.venv\Scripts\python -m story_audiobook.web
```

Tùy chọn dòng lệnh hỗ trợ đồng nhất cho cả ba cách gọi:

```powershell
.venv\Scripts\python -m story_audiobook --port 8765 --library "D:\DuongDan\ThuVien" --max-upload-mb 100
```

| Tham số | Mặc định | Mô tả |
| --- | --- | --- |
| `--port` | `8765` | Cổng HTTP cục bộ trên `127.0.0.1` (`0..65535`; truyền `0` để hệ điều hành tự chọn cổng trống). |
| `--library` | `Documents\StoryAudiobook` | Thư mục thư viện dự án. Khi bỏ trống, ứng dụng tra cứu thư mục `Documents` qua **Windows Known Folder** (nhận đúng cả trường hợp `Documents` nằm trên OneDrive). |
| `--max-upload-mb` | `100` | Giới hạn dung lượng tệp EPUB/PDF tải lên tính bằng MB (`1..512`). |

Máy chủ từ chối mọi yêu cầu có `Host`, `Origin`, `Referer` hoặc `Sec-Fetch-Site` ngoài máy cục bộ, áp dụng CSP `default-src 'self'` và yêu cầu mã `X-CSRF-Token` theo phiên cho mọi thao tác ghi dữ liệu.

### Nâng cấp từ bản cài mã nguồn desktop hoặc tệp wheel cũ (`0.1.0` → `0.1.1`)

Bản Web Studio nâng mã phiên bản gói lên **`0.1.1`**, đổi `story-audiobook` từ `[project.gui-scripts]` sang **`[project.scripts]`** (console script), gỡ bỏ phụ thuộc `PySide6` / `PySide6-Fluent-Widgets`, nâng mức tối thiểu của `pypdf` lên **`>=6.21.4,<7`**, và đóng gói đầy đủ tài nguyên tĩnh trong `story_audiobook/web/static/` (phục vụ công khai qua `/assets/`) cùng [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md). Dùng lệnh `pip install --upgrade` thông thường trong `.venv` sẵn có (hoặc tạo `.venv` mới sạch) để tự động thay bản `0.1.0` cũ, thay launcher GUI sang console script và nâng `pypdf` lên `>=6.21.4,<7`:

```powershell
# Từ mã nguồn (editable — chạy lại sau git pull để cập nhật console script và metadata):
.venv\Scripts\python -m pip install --upgrade -e .
# Hoặc từ mã nguồn (cài bản thường):
.venv\Scripts\python -m pip install --upgrade .
# Hoặc từ tệp wheel 0.1.1 đã đóng gói:
.venv\Scripts\python -m pip install --upgrade path\to\story_audiobook-0.1.1-py3-none-any.whl
```

Kiểm tra sau nâng cấp:

```powershell
.venv\Scripts\python -m pip check
.venv\Scripts\python -m story_audiobook --help
.venv\Scripts\story-audiobook --help
```

### Mở lại và tiếp tục dự án đã tạo từ bản EXE cũ

1. **Đóng hoàn toàn cửa sổ bản EXE cũ** trước khi chạy bản web để nhả khóa `.project.lock` của các dự án đang mở.
2. **Thư viện mặc định và fallback cấu hình desktop:** Khi chạy bản web với thư viện mặc định (`Documents\StoryAudiobook` qua Windows Known Folder), ứng dụng tự đọc fallback cấu hình desktop cũ qua Windows Registry (`winreg`) nếu chưa có `<library_dir>/web-settings.json`, đồng thời đọc lại khóa API từ **Windows Credential Manager** theo URL đã chuẩn hoá.
3. **Thư viện tùy chỉnh (`--library`) cô lập cấu hình:** Khi bạn truyền `--library "<đường dẫn>"`, bản web dùng tệp `<library_dir>/web-settings.json` riêng của thư viện đó, không lấy fallback từ cấu hình desktop mặc định.
4. **Dự án từng lưu ngoài thư viện mặc định (`projects/recent` cũ):** Bản web **không tự động nhập hoặc mở** các dự án nằm trong danh sách `projects/recent` cũ trỏ ra ngoài thư viện. Nếu trước đây bạn lưu dự án ở thư mục khác, hãy truyền `--library "<thư-mục-cha-của-dự-án>"` khi khởi chạy (nếu thư mục cha chỉ chứa các thư mục dự án phù hợp) hoặc sao chép thư mục dự án vào trong `Documents\StoryAudiobook`.
5. **Quy trình thống nhất và không cấp quyền AI ngầm:** Bản web Studio đã thống nhất toàn bộ công việc vào **quy trình theo ngôn ngữ bản audio** (không còn chuyển đổi chế độ Nhanh / Chuyên nghiệp). Khi mở lại dự án cũ — kể cả dự án từng tạo ở chế độ Chuyên nghiệp hay Nhanh trước đây — toàn bộ tiến độ, bản dịch, danh bạ nhân vật, phân vai và tệp MP3 đã lưu trong SQLite đều được giữ nguyên. Bản web không tự động chạy tiếp khi mở dự án, không tự cấp quyền gửi AI (nếu máy chủ AI thay đổi hoặc chưa cấp quyền cho dự án đó, ứng dụng sẽ hỏi xác nhận rõ ràng), và không tự động gửi lại các yêu cầu AI đang ở trạng thái chưa rõ kết quả (luôn yêu cầu xác nhận bằng mã dùng 1 lần `retry_token`).

## Quản lý thư viện, nhiều tập và phiên bản

### Thư viện dự án

Trên giao diện web, cột thư viện bên trái hiển thị danh sách các dự án cục bộ. Khi nạp thư viện, ứng dụng chỉ hiển thị các thư mục còn tệp `project.db` hợp lệ; nhấp chuột phải vào dự án (hoặc nhấn giữ trên điện thoại) để **Đổi tên** hoặc **Xóa dự án**. Nếu thư viện nằm trên ổ rời, hãy cắm lại ổ rồi làm mới trang hoặc khởi chạy lại máy chủ web.

### Làm việc với bộ truyện nhiều tập

Trong dự án đang mở trên web, bạn có thể dùng nút **Thêm tập…** để tải thêm tệp EPUB hoặc PDF mới vào cùng bộ truyện:

- Các tập trong cùng dự án dùng chung danh bạ nhân vật, biệt danh và phân vai theo ngôn ngữ. Bước quét trước (pre-scan) của tập mới đọc danh bạ đã lưu của cả bộ; giọng giữa các tập tự động đồng bộ mà không cần khoá thủ công từng nhân vật, và kể cả khi chạy lại bước 3 chỉ các vai mới xuất hiện chưa có giọng mới được gán thêm. Nếu mô hình hiện tại không còn mã giọng đó, ứng dụng báo để bạn chọn lại thay vì tự đổi giọng khác.
- Khi phân tích hoặc dịch tập sau, ứng dụng lưu tóm tắt theo tập từ kết quả phân tích và chỉ gửi phần tóm tắt có giới hạn của các tập trước làm ngữ cảnh, không gửi lại toàn bộ EPUB cũ. Tóm tắt này không phải bằng chứng để gán một câu thoại; ứng dụng vẫn đối chiếu với chương đang đọc.
- MP3 của các chương mới đánh số tiếp theo cả bộ. Bản dịch gộp toàn bộ lưu ở `ban-dich-bo.vi.txt`, không ghi đè `ban-dich.vi.txt` của tập 1.
- Đổi bộ chọn tập trên thanh đầu dự án chỉ lọc danh sách chương và phạm vi xem/nghe; thao tác này không khởi động AI và không làm thay đổi phạm vi của tác vụ đang chạy nền.

### Phiên bản dự án trong lõi SQLite

Mỗi dự án hỗ trợ nhiều phiên bản độc lập (lưu danh mục tại `.project-runs/catalog.sqlite3`). Mỗi phiên bản chứa đủ mọi tập EPUB/PDF và kết quả xử lý riêng, không phải lịch sử riêng của từng tập; lịch sử từng tập từ dự án cũ không tự ghép thành phiên bản dự án phỏng đoán:

- Tạo phiên bản mới giữ nguyên tệp nguồn, bản nguồn đã sửa, cấu hình và quyền gửi máy chủ, nhưng tạo trạng thái sạch cho mọi tập (không lấy lại phân tích, bản dịch, danh bạ, giọng hay trạng thái duyệt từ phiên bản cũ) và không gọi API hay tự chạy.
- **Chạy lại toàn bộ** bắt đầu từ Phân tích và chạy đến Ghép audio trong phạm vi đang chọn. Nếu chọn Tập 2 thì chỉ các chương đang bật của Tập 2 được xử lý. Chọn toàn truyện nếu muốn chạy tất cả các tập. Bản đọc nguyên tác bỏ qua dịch. Phân tích nhân vật được dùng chung nên kết quả mới có thể ảnh hưởng đến các bản ngôn ngữ khác.
- **Chỉ chạy lại bước này** dừng sau bước đang chọn. Ở các bước giữa, **Chạy lại từ bước này** chạy tiếp đến khi ghép xong MP3. Ví dụ, chọn từ Dịch để dịch lại, gán giọng, tạo audio và ghép MP3 mà không phân tích lại. Nếu chỉ chạy lại Dịch thì quy trình dừng sau khi dịch. Các bước sau có thể cần cập nhật nếu nội dung thay đổi.
- Chạy lại có thể phát sinh phí AI và thay thế kết quả đã tạo. Studio tuân theo các quy tắc hiện có về giọng khóa, đồng bộ giọng giữa các tập và giữ bản dịch sửa tay. Muốn lưu độc lập toàn bộ kết quả trước khi làm lại, hãy tạo phiên bản dự án mới.
- Phiên bản gốc bảo toàn CSDL, nguồn và tệp xuất cũ; mỗi dự án luôn giữ ít nhất một phiên bản chính.

- Trên giao diện web hiện tại, nếu dự án đã có nhiều phiên bản trong `.project-runs/catalog.sqlite3`, bộ chọn phiên bản trong cột chương cho phép **chuyển đổi qua lại giữa các phiên bản có sẵn** và bảo vệ chống ghi nhầm khi mở nhiều tab (409 nếu tab đang hiển thị phiên bản cũ).
- Nhấp chuột phải vào dự án hoặc nhấn giữ tên dự án trên điện thoại để **Đổi tên** hay **Xóa dự án**. Đổi tên dự án áp dụng đồng nhất cho mọi phiên bản chạy đã lưu (`PATCH /api/projects/{id}`). Hộp xác nhận xóa hiển thị đầy đủ tên dự án; Studio đợi các luồng đọc/tải kết thúc, giải phóng tệp âm thanh và kiểm tra khóa `.project.lock` trước khi xóa.
- Các thao tác **tạo phiên bản chạy mới**, **xóa phiên bản**, **xóa tập** hoặc **tách/cắt chương** hiện **chưa có trên giao diện web**.

### Sao lưu và nâng cấp dự án cũ

Để sao lưu, hãy đảm bảo không có tác vụ nền nào đang chạy rồi dừng máy chủ web (`Ctrl+C` trong cửa sổ terminal) trước khi chép cả thư mục dự án. Không chép riêng `project.db` khi máy chủ đang mở hoặc đang ghi dữ liệu. Khi chuyển sang máy mới, thiết lập lại môi trường giọng đọc offline (`runtime/`), chép theo `omnivoice-voices/` nếu dùng OmniVoice, và nhập lại khóa API trong mục Cài đặt trên web (ứng dụng hỏi lại quyền gửi nếu địa chỉ máy chủ thay đổi).

Khi mở dự án tạo bằng phiên bản cũ hơn, lõi SQLite tự nâng cấu trúc dữ liệu và giữ các chương hiện có ở tập 1. Nên sao lưu cả thư mục dự án trước khi nâng cấp.

## Giao diện web Studio 4 cột nền sáng và đầu ra audio

Giao diện web dùng ngôn ngữ **Studio 4 cột nền sáng** (`#1E193B` thanh dự án bên trái, `#FFFFFF` ba cột nội dung với đường kẻ mảnh `#ECEEF0`, nút chính `#5D36FE`, badge `Active` `#E9F7F2` / `#406756`, bộ 9 component Sakuga dùng chung tuân thủ nghiêm CSP `style-src 'self'`, chi tiết tại [DESIGN.md](../DESIGN.md)).

> **Lưu ý tư liệu lịch sử:** Các ảnh chụp trong [ui-captures/](../ui-captures/) và báo cáo [docs/history/UI_REDESIGN_REPORT.md](history/UI_REDESIGN_REPORT.md) là tư liệu lịch sử của giao diện desktop PySide6/Fluent trước khi refactor sang bản web, được giữ nguyên làm ngữ cảnh tham khảo và không mô tả giao diện web hiện hành.

### Bố cục Studio 4 cột hiện hành

- **Cột 1 — Thanh dự án (`#1E193B`):** Biểu tượng Story Audiobook, nút **`+ Tạo`** (`#5D36FE`) mở hộp thoại nhập EPUB/PDF cục bộ, danh sách tile dự án đang mở/đã lưu và nút bánh răng **Cài đặt** ở chân cột.
- **Cột 2 — Tập & Danh sách chương (`Tập`):** Bộ chọn tập (`<sakuga-select>`), nút **`+`** để thêm tập EPUB/PDF mới vào dự án hiện tại, và danh sách chương hiển thị thời lượng và số từ. Bấm tên chương để hiện **Bỏ qua chương**. Chương đã bỏ qua vẫn nằm trong danh sách và có nút **Đưa vào lại**. Lựa chọn áp dụng cho tập và phiên bản đang mở, giữ lại văn bản, bản sửa và MP3 có sẵn.
- **Cột 3 — Khung đọc & Biên tập câu thoại, Thanh bản ngôn ngữ & Trình phát sóng âm:**
  - Phần đầu hiển thị tên dự án, tập/chương, nút **Bỏ qua chương / Đưa vào lại**, thanh **Bản âm thanh** (mở bản đã lưu hoặc thêm một trong **14 ngôn ngữ audio**: `vi`, `en`, `zh`, `ja`, `ko`, `fr`, `de`, `es`, `it`, `pt`, `ru`, `hi`, `th`, `id` với 0 lượt AI khi duyệt; xác nhận **ngôn ngữ gốc của tập** tách biệt — tự đọc từ metadata `<dc:language>` của từng tập EPUB, hoặc chọn/nhập tay mã BCP47 bất kỳ như `ja`, `fr`, `th`, `ar`, `pt-BR`, `en-GB`, `zh-Hant` cho PDF hoặc EPUB chưa rõ ngôn ngữ gốc), thanh **các bước Studio** (ẩn bước dịch cho nguyên tác) (`1. Phân tích`, `2. Dịch`, `3. Gán giọng`, `4. Tạo audio`, `5. Ghép audio`) và các điều khiển của bước đang chọn.
  - Khung cuộn giữa hiển thị thẻ câu thoại đã dịch hoàn tất (hoặc bản gốc đã phân tích ở chế độ **Đọc nguyên tác** giữ nguyên chính tả/chữ viết gốc) với phân trang cửa sổ mượt (`<= 150` thẻ gắn DOM cùng lúc) cho chương dài. Ở từng câu (trong cả khung đọc và bước **2. Dịch** đối chiếu song song), bạn có thể bấm **Sửa câu**, nghe thử đúng câu đã sửa (**Nghe câu đã sửa** / **Nghe thử câu**), và khi nguyên tác thay đổi sau lần sửa tay sẽ thấy nhãn **Cần xem lại** để chọn **Giữ bản sửa** hoặc **Nhận bản dịch mới**. Bước **3. Gán giọng** hiển thị danh sách nhân vật kèm nghe thử giọng cục bộ và tùy chọn **Dùng một giọng cho cả cuốn** (có nghe thử đoạn thoại và hộp xác nhận trước khi ghi đè các vai đã gán).
  - Trình phát sóng âm cố định đáy gồm sóng âm `<canvas>` + thanh tua bàn phím/chuột, nút **`↺15 / ▶⏸ / ↻15`**, đồng hồ `tabular-nums`, popover âm lượng `<sakuga-slider>`, bộ chọn **`Tốc độ phát`** (`x0.75..x2.0`), **`Tự cuộn`** (`Bật`/`Tắt`), phát từng đoạn thoại và nút tải MP3 gắn rõ từng bản ngôn ngữ (từng chương, tệp gộp hoặc **Bản xuất trước**).
- **Cột 4 — Xuất đầu ra & Danh sách giọng (`Giọng đọc`):** Nút chính **Bắt đầu** hoặc **Tiếp tục** (chạy một bản ngôn ngữ mỗi lượt), công tắc **Tự động**, nút **Mở thư mục MP3 cục bộ**, nút **Tạm dừng** khi đang chạy, nút **Nghe MP3 gộp** và **Tải MP3 gộp** gắn rõ ngôn ngữ khi bản gộp đã sẵn sàng, khung **Bản xuất trước** cùng nhãn **Cần tạo lại** khi nội dung hoặc giọng thay đổi sau lần xuất trước, hộp tiến độ chỉ hiện khi đang chạy hoặc có cảnh báo, và mục **`Giọng đọc`** hiển thị avatar SVG cục bộ cùng nút **`Gán giọng` / `Đổi giọng`**.

### Tạo bản audio nguyên tác và bản dịch của cùng một sách

Khi tạo dự án, chọn EPUB hoặc PDF rồi xác nhận **Ngôn ngữ sách** và **Ngôn ngữ bản âm thanh**. Lựa chọn **Giống ngôn ngữ sách** cập nhật theo ngôn ngữ nguồn. Bấm **Tạo bản âm thanh** để mở sách trong Studio. Nếu chọn riêng một ngôn ngữ audio, Studio giữ lựa chọn đó khi bạn sửa ngôn ngữ sách. Bản nguyên tác hiển thị bốn bước — phân tích, gán giọng, tạo audio và ghép. Bản dịch có thêm bước dịch.

Trong Studio, chọn **Thêm ngôn ngữ** để tạo bản audio khác từ cùng một sách. Mở lại bản đã lưu bằng bộ chọn bản audio. Mỗi ngôn ngữ có giọng, tiến độ và tệp xuất riêng.

1. **Phân biệt ngôn ngữ gốc của tập và 14 bản đích:**
   - **Ngôn ngữ gốc của tập (đầu vào):** Tự động nhận từ metadata EPUB từng tập hoặc xác nhận thủ công khi nhập PDF / EPUB thiếu thẻ ngôn ngữ. Hỗ trợ mọi mã BCP47 hợp lệ (kể cả ngôn ngữ không nằm trong 14 bản đầu ra như `ar`).
   - **14 ngôn ngữ audio (đầu ra):** `vi`, `en`, `zh`, `ja`, `ko`, `fr`, `de`, `es`, `it`, `pt`, `ru`, `hi`, `th`, `id`. Studio hỗ trợ **dịch trực tiếp giữa các cặp ngôn ngữ không qua tiếng Anh trung gian** — ví dụ nguyên tác tiếng Nhật → tiếng Pháp (`ja → fr`), tiếng Pháp → tiếng Hàn (`fr → ko`), tiếng Thái (xác nhận tay) → tiếng Indonesia (`th → id`). Khi ngôn ngữ gốc của tập trùng bản đích, Studio tự chuyển sang chế độ **Đọc nguyên tác** và bỏ qua bước 2.
2. **Các bước của bản dịch từ phân tích đến tải MP3:**
   1. **Bước 1 (`1. Phân tích`):** Nhận diện danh bạ nhân vật, ngôi kể, phân đoạn và người nói (hỗ trợ nút **Sửa người nói chương này** khi phát hiện đoạn thoại bị gắn `SYS_NARRATOR` mà vẫn bảo toàn bản dịch hiện có). Kết quả phân tích được tái sử dụng cho mọi bản ngôn ngữ khác của cùng tập mà không cần gọi AI phân tích lại.
   2. **Bước 2 (`2. Dịch`):** Dịch kịch bản trực tiếp từ ngôn ngữ gốc của tập sang bản ngôn ngữ đích đang chọn (ví dụ `vi`, `ja`, `fr`, `ko`, `id`…) trên các phân đoạn đã lưu và cho phép xem đối chiếu song song, sửa từng câu và nghe thử đúng câu đã sửa. Trước lần gửi AI đầu tiên của máy chủ/bản ngôn ngữ, Studio luôn mở hộp thoại xác nhận quyền gửi ghi rõ bản ngôn ngữ đích, chế độ, địa chỉ máy chủ và mô hình (không gọi mô hình bên ngoài).
   3. **Bước 3 (`3. Gán giọng`):** Chọn bộ đọc cục bộ tương thích trong **Cài đặt → Giọng đọc & FFmpeg** hoặc chọn riêng **Bộ đọc bản này** trong khu vực **Giọng đọc** (ví dụ **eSpeak NG 1.52.0** cho cả 11 bản mới và `en`/`zh`, hoặc **OmniVoice** khi đã có giọng mẫu gắn đúng ngôn ngữ đích). Gán giọng hợp lệ từ danh mục cục bộ theo chiến lược **AI đề xuất** hoặc **Gán cục bộ (0 phí AI)**, đồng thời hỗ trợ nghe thử giọng, **Dùng một giọng cho cả cuốn** (có xác nhận ghi đè) và **`Gán giọng` / `Đổi giọng`** thủ công. Studio **không bao giờ tự thay bằng giọng của ngôn ngữ khác**.
   4. **Bước 4 (`4. Tạo audio`):** Tổng hợp MP3 từng chương hoàn toàn cục bộ trên máy (0 phí AI, kèm lập chỉ mục sóng âm & mốc câu cho `Tự cuộn`). Riêng bản tiếng Nhật (`ja`) khi đọc bằng **eSpeak NG**, văn bản hiển thị trong khung đọc và tệp xuất vẫn giữ nguyên kanji; ứng dụng chỉ tự động chuyển kanji → kana cục bộ lúc tổng hợp âm thanh để eSpeak NG đọc tự nhiên hơn (không cần người dùng xử lý văn bản trước; tên riêng vẫn nên nghe đối chiếu).
   5. **Bước 5 (`5. Ghép audio`):** Ghép các MP3 chương thành tệp MP3 gộp hoàn chỉnh gắn rõ mã bản ngôn ngữ để phát trực tiếp qua **Nghe tệp MP3 gộp** hoặc tải về qua **Tải tệp MP3 gộp** (ví dụ `?language=fr&download=1`, giữ nguyên **Bản xuất trước** khi nội dung hoặc giọng thay đổi). Nút **Mở thư mục MP3 cục bộ** mở thư mục chứa tệp trên máy. Bước này chạy hoàn toàn cục bộ và không phát sinh phí AI.

> **Giới hạn hiện tại của bản web:** Chưa hỗ trợ tạo/xóa phiên bản chạy mới, tách chương hoặc xóa từng tập, hay chỉnh trực tiếp hồ sơ nhân vật / quy tắc xưng hô / bảng thuật ngữ trên giao diện web.

### Xem kết quả khi đang chạy và nhật ký tiến trình

Khi tác vụ nền đang chạy, giao diện chỉ hỏi trạng thái nhẹ `GET /api/projects/{id}/job` để cập nhật tiến độ mà **không làm nhảy vị trí cuộn khung đọc và không ngắt hay tua lại trình phát âm thanh**. Mở hoặc thu gọn **Nhật ký chạy nền** không xóa log và không dừng tác vụ đang chạy.

### Ngắt nghỉ theo ngữ cảnh và tệp MP3 hoàn chỉnh

Khi phân tích nguyên văn hoặc dịch, AI có thể gợi ý nghỉ ngắn hơn hoặc dài hơn ở một số vị trí. Ứng dụng lưu gợi ý riêng cho từng bản đọc mà không chèn ký hiệu vào văn bản. Lúc tạo MP3, ứng dụng đo khoảng lặng sẵn có trong từng clip WAV rồi chỉ bù phần còn thiếu (không gọi AI), đồng thời áp dụng quy tắc mặc định cho hết câu, đổi lượt nói và xuống đoạn ở những chỗ không có gợi ý.

Với dự án cũ, hãy mở bằng phiên bản mới rồi chạy lại bước phân tích hoặc dịch để lấy gợi ý ngắt nghỉ trước khi tạo lại audio. Đoạn dịch đã sửa tay không bị ghi đè; nếu bạn đổi nội dung một đoạn, gợi ý cũ của đoạn đó bị bỏ về mức mặc định. Các clip WAV trùng văn bản, giọng, mô hình và ngôn ngữ được tái sử dụng; đổi riêng mức nghỉ không phải đọc lại.

Khi tạo audio trên **bản web** (`keep_chapter_files=True`), ứng dụng giữ **cả tệp MP3 từng chương lẫn tệp MP3 gộp** cho phạm vi vừa chạy (`audio/vi/tap-0001.mp3` khi chạy theo tập hoặc `audio/vi/toan-bo.mp3` khi chạy cả bộ), giúp bạn nghe/tải từng chương riêng hoặc nghe liền mạch toàn tập, đồng thời dọn các clip WAV tạm sau khi xuất MP3 chương. Riêng các dự án cũ đã hoàn tất bằng bản desktop cũ trước đây có thể chỉ còn tệp MP3 gộp (hiển thị nhãn **Chỉ có trong tệp gộp** và vẫn nghe/tải bản gộp trực tiếp). Nếu tạm dừng hoặc gặp lỗi giữa chừng, ứng dụng giữ phần đã tạo để chạy tiếp và không xóa tệp MP3 cuối cũ. Khi bạn đổi giọng hoặc sửa chữ ở một chương, chỉ chương chịu ảnh hưởng bị đánh dấu cần tạo lại MP3; MP3 cũ vẫn nghe được cho đến khi bản mới tạo xong.

### Xuất M4B có mục lục chương và ảnh bìa

Chọn ấn bản và tập muốn giao, rồi kiểm tra nút tải MP3 gộp ở cột kết quả. Khi có bản gộp hiện hành, bấm **Xuất M4B**. Studio tự điền tên sách và dùng ảnh JPEG hoặc PNG được đánh dấu là bìa trong EPUB của tập đã chọn. Khi xuất toàn bộ truyện, Studio lấy thông tin từ tập đầu tiên. Nếu nguồn thiếu tiêu đề, Studio điền tên dự án. Nếu thiếu bìa phù hợp, tệp M4B vẫn xuất được và không có bìa nhúng. Bạn có thể sửa tên, chọn ảnh khác (JPEG hoặc PNG tối đa 5 MiB), hoặc thêm tác giả và người đọc. Sau khi xuất xong, mở tệp `.m4b` bằng trình nghe audiobook và chọn một chương từ mục lục.

Bước này mã hóa lại bản MP3 đã ghép thành AAC ngay trên máy, dùng FFmpeg và FFprobe. Với thư viện cũ chỉ còn tệp gộp, nếu Studio báo thiếu mốc chương, hãy tạo lại audio từng chương và ghép lại đúng tập hoặc toàn bộ truyện trước khi xuất M4B.

## Nhân vật, danh tính và xưng hô theo người nghe

### Danh bạ nhân vật, ngôi kể và vai cố định

Mỗi bộ truyện có một danh bạ nhân vật gồm ID ổn định, tên chuẩn, biệt danh, giới tính và đặc điểm. Đổi tên nhân vật không làm đổi ID hay giọng đã gán. Khi ngôi kể thứ nhất (POV ngôi một) đã gắn với một nhân vật, ứng dụng dùng chung giọng nhân vật đó cho lời kể, độc thoại nội tâm và lời thoại. Người kể ngôi thứ ba dùng giọng riêng, không tự mặc định là nhân vật chính.

Một mô tả chưa rõ danh tính (như `the red hair boy`) chỉ nhận mã tạm `TEMP_*` và chưa tạo ngay hồ sơ nhân vật. Sau khi có kịch bản toàn chương, ứng dụng chỉ gọi AI đối chiếu nếu chương đó có mã `TEMP_*`; chương không có mã tạm sẽ bỏ qua lượt AI này. Khi một mô tả được xác nhận thuộc về nhân vật cụ thể (ví dụ Sudou), mô tả đó thành biệt danh để dùng lại ở chương sau và tập sau. Chỉ cá nhân có tên riêng và bằng chứng lặp lại mới trở thành nhân vật chính thức.

Bốn vai cố định do ứng dụng tự quản lý (không phải hồ sơ nhân vật) gồm `SYS_NARRATOR`, `SYS_CROWD`, `SYS_EXTRA_MALE` và `SYS_EXTRA_FEMALE`. Các nhóm như `Ike and friends`, `noisy crowd` hoặc `students` dùng vai đám đông. Phản hồi AI mới chứa mã hoặc ID lạ hay tham chiếu sai loại sẽ bị từ chối thay vì đoán người nói. Với ID hỏng trong dữ liệu cũ, ứng dụng chuyển về vai phụ an toàn và gắn cờ cảnh báo kiểm tra danh tính.

Khi gộp hai hồ sơ trùng nhau trong lõi dữ liệu, ứng dụng cập nhật ID người nói, POV, biệt danh và phân vai (cần rà kỹ khi hai nhân vật cùng họ). Vai, bản dịch sửa tay và giọng đã lưu được giữ khi tiếp tục hoặc chạy lại một chương; các tệp MP3 chịu ảnh hưởng cần được tạo lại.

### Quy tắc xưng hô theo người nghe

Lõi dữ liệu lưu quy tắc đại từ xưng hô riêng theo từng chiều nói và theo ngôn ngữ dịch, ví dụ Ayanokouji xưng "tôi" với Suzune nhưng xưng "em" với cô Chabashira. Lượt nói với nhóm, nói một mình hoặc chưa rõ người nghe không áp dụng quy ước của một cá nhân. Quy tắc này là từ ưu tiên khi câu cần đại từ, không ép chèn đại từ vào mọi câu.

Các quy tắc xưng hô đã lưu (kể cả ngoại lệ theo cảnh hoặc mốc truyện), thuật ngữ và dữ kiện liên quan được gửi kèm trong lượt phân đoạn và dịch. Sau khi đổi người nghe hoặc quy tắc, các đoạn dịch chịu ảnh hưởng sẽ được đánh dấu cũ để chạy lại; các đoạn đã sửa tay không bị ghi đè.

Các hồ sơ nhân vật, quy tắc xưng hô và bảng thuật ngữ đã lưu trong SQLite (kể cả dữ liệu từ phiên bản cũ) đều được giữ nguyên và sử dụng tự động trong quy trình 5 bước của bản web. Giao diện web Studio hiện hành đã gỡ bỏ chế độ **Chuyên nghiệp** cũ nên không còn các thẻ chỉnh sửa trực tiếp **Nhân vật** hay **Xưng hô & Thuật ngữ**.

## Giọng đọc offline nâng cao và OmniVoice

### Phân vai độc lập theo bộ đọc và mã ngôn ngữ

Ứng dụng nạp một bộ đọc tại một thời điểm và lưu phân vai, khóa giọng riêng cho từng bộ đọc (**VieNeu**, **OmniVoice**, **Kokoro ONNX**, **eSpeak NG**, **Supertonic 3**) và từng bản đọc (**Bản dịch** hoặc **Bản gốc**). Trong khu vực **Giọng đọc** (cột phải và bước **3. Gán giọng**), mỗi bản ngôn ngữ có thể để **Tự động** (theo bộ đọc mặc định của ứng dụng) hoặc chọn riêng một bộ đọc tương thích (**Bộ đọc bản này**) mà vẫn giữ nguyên các tệp MP3 đã xuất của các bản ngôn ngữ khác. Bộ đọc **eSpeak NG 1.52.0** chạy hoàn toàn cục bộ trên **CPU** (không dùng GPU/CUDA hay bộ nhớ đệm VieNeu), tích hợp sẵn từ điển và ngôn ngữ cho **13 bản đầu ra** (`en`, `zh`, `ja`, `ko`, `fr`, `de`, `es`, `it`, `pt`, `ru`, `hi`, `th`, `id`), hỗ trợ cài tự động trên Windows x64 hoặc chọn thư mục cục bộ chứa `espeak-ng` và `espeak-ng-data`. Với riêng tiếng Nhật (`ja`) dùng eSpeak NG, văn bản trong khung đọc và bản xuất vẫn giữ chữ kanji bình thường (không cần người dùng tiền xử lý); chỉ ở bước tổng hợp âm thanh eSpeak NG, ứng dụng mới tự động chuyển kanji sang kana cục bộ bằng `pykakasi` (tên riêng hoặc cách đọc ngoại lệ có thể vẫn cần nghe kiểm tra). Bộ đọc **OmniVoice** có thể dùng tùy chọn cho mọi bản trong 14 ngôn ngữ đích khi có mô hình cục bộ và giọng mẫu gắn đúng ngôn ngữ đích trong `omnivoice-voices/`. Bộ đọc **Supertonic 3** chạy cục bộ trên **CPU** **chỉ cho tiếng Anh** (không hỗ trợ các ngôn ngữ khác) và tuân theo [giấy phép OpenRAIL](https://huggingface.co/Supertone/supertonic-3/blob/3cadd1ee6394adea1bd021217a0e650ede09a323/LICENSE) của nhà phát hành mô hình, bao gồm yêu cầu công bố rõ bản đọc do máy tạo theo điều khoản hạn chế sử dụng mục (e). Chuyển sang OmniVoice, eSpeak NG hoặc Supertonic 3 không ghi đè phân vai VieNeu đã lưu; chuyển ngược lại VieNeu sẽ thấy lại danh sách cũ. Dự án cũ tự tách phân vai theo bộ đọc khi mở. Khi bản gốc và bản dịch dùng hai bộ đọc khác nhau, hãy chọn **Bộ đọc bản này** hoặc đổi bộ đọc trong mục **Cài đặt** tương ứng (không cần đổi lại bộ đọc chỉ để nghe MP3 đã có). Nếu bạn đổi sang mô hình mới trong cùng bộ đọc mà thiếu mã giọng cũ hoặc thiếu giọng khớp ngôn ngữ bản đích, ứng dụng sẽ báo chọn lại hoặc chọn bộ đọc tương thích — **không bao giờ tự thay bằng giọng của ngôn ngữ khác**.

Về mã ngôn ngữ, mã chung như `en` cho phép chọn cả giọng `en-US` lẫn `en-GB`. Nếu bản đọc đặt rõ là `en-US`, ứng dụng sẽ không cho chọn hay đề xuất giọng `en-GB`. Bước thử bộ đọc ưu tiên ngôn ngữ gốc trước rồi mới đến ngôn ngữ đích; nếu mô hình không hỗ trợ cả hai, ứng dụng báo lỗi thay vì đọc thử bằng ngôn ngữ khác.

### Danh sách giọng được phép dùng và AI đề xuất giọng

Danh sách giọng được phép dùng lưu riêng theo dự án, bộ đọc và ngôn ngữ:

- Nếu danh sách trống (bỏ chọn tất cả), ứng dụng không cho phép gán thêm giọng mới. Cả **Gán cục bộ** lẫn **AI đề xuất giọng** trong bước **3. Gán giọng** đều chỉ chọn trong danh sách này; các phân vai đã lưu trước đó vẫn được giữ nguyên.
- Khi bật tùy chọn cho phép dùng chung giọng, nhiều vai có thể dùng chung nếu danh sách giọng ít hơn số vai; nếu tắt, ứng dụng báo thiếu giọng thay vì tự dùng lặp hay lấy giọng ngoài danh sách.
- **AI đề xuất giọng** gửi tên, ngôn ngữ và mô tả của từng giọng được phép dùng (gồm giới tính, độ tuổi, chất giọng, vùng giọng lấy từ hồ sơ nguồn; ứng dụng không tự nghe WAV để xác nhận, thông tin thiếu hoặc mâu thuẫn được coi là chưa rõ chứ không đoán theo tên), kèm đặc điểm nhân vật và một số câu thoại mẫu. **Tự gán giọng** chỉ phân bổ đều các giọng còn dùng được mà không đối chiếu theo mô tả nhân vật.

Trên giao diện web Studio hiện hành (không còn chế độ **Chuyên nghiệp**), bạn quản lý phân vai tại bước **3. Gán giọng** (cột giữa) và mục **Giọng đọc** (cột phải): nạp lại danh mục giọng cục bộ, nghe thử giọng đã gán, **Gán giọng / Đổi giọng** thủ công, bật/tắt giữ giọng khi chạy lại (với truyện 1 tập; bộ nhiều tập tự đồng bộ giữa các tập), và chạy bước **3. Gán giọng** theo chiến lược **AI đề xuất** hoặc **Gán cục bộ (0 phí AI)**. Giao diện web hiện chưa hiển thị bảng chọn thủ công danh sách **Giọng được phép dùng** hay công tắc **Cho phép dùng chung giọng**, nhưng cấu hình đã lưu trong dự án vẫn được lõi dữ liệu tôn trọng (và máy chủ cục bộ vẫn cung cấp endpoint `POST /api/projects/{id}/voices/policy`).

### Thư viện giọng preset và mẫu cảm xúc cho OmniVoice

OmniVoice không đi kèm danh sách giọng đặt tên sẵn. Thư viện giọng OmniVoice nằm tại `omnivoice-voices/` cạnh các thư mục dự án trong thư viện (mặc định `Documents\StoryAudiobook\omnivoice-voices`). Hãy sao lưu thư mục này cùng dự án nếu bạn muốn tạo thêm audio trên máy khác. Chế độ tự động chỉ lấy giọng từ thư viện đã chuẩn bị sẵn; nếu thư viện trống, ứng dụng sẽ báo thiếu giọng thay vì tự chạy.

Để thêm 1 giọng, mở **Cài đặt → Giọng đọc & FFmpeg**, chọn **OmniVoice** rồi bấm **Thêm giọng** (cũng có thể mở từ bảng **Giọng đọc** hoặc hộp thoại **Gán giọng / Đổi giọng**). Nhập tên người nói và chọn **1–8 tệp Trung tính** (tệp đầu tiên là mẫu chính khi đọc). Các mẫu **Vui**, **Buồn**, **Giận** là **tùy chọn**. Khi lời thoại cần một cảm xúc bạn chưa thu, Studio dùng mẫu **Trung tính**. Mỗi đoạn dài **1–20 giây**, tối đa 16 MiB. Mỗi lượt gửi một giọng có giới hạn 65 MiB, tính cả các tệp và thông tin đi kèm. Biểu mẫu nhận WAV và, khi có FFmpeg, cả MP3, M4A, FLAC và OGG. Mẫu 5–10 giây chỉ có lời của một người, thu rõ và ít tạp âm, sẽ dễ dùng hơn.

Mỗi người nói được lưu trong một thư mục riêng. Ví dụ nếu đặt tên là `Nam`, Studio tạo thư mục `omnivoice-voices/Nam/` chứa `neutral.wav` (mẫu Trung tính chính), các mẫu Trung tính phụ `neutral-2.wav`…`neutral-8.wav` (khi chọn nhiều tệp Trung tính), các tệp cảm xúc tùy chọn `happy.wav`, `sad.wav`, `angry.wav` (nếu có tải) và `voice.json`. Tệp `voice.json` giữ mã giọng ổn định, nhãn hiển thị và ngôn ngữ (mặc định `vi`), nên đổi tên hay cập nhật mẫu không làm mất các phân vai đã gán. Sau khi xác nhận, **Nam** xuất hiện ngay dưới dạng một giọng duy nhất. Nếu đang gán vai, kiểm tra lựa chọn rồi bấm **Lưu giọng** để áp dụng.

<a id="them-nhieu-giong"></a>

#### Thêm nhiều giọng cùng lúc

1. Mở **Cài đặt → Giọng đọc & FFmpeg**, chọn **OmniVoice** rồi bấm **Thêm nhiều giọng**.
2. Nếu mỗi người có một bản thu, chọn tất cả các tệp cùng lúc. `Mai.wav` và `Nam.mp3` sẽ tạo hai giọng **Mai** và **Nam**, mỗi giọng dùng bản thu tương ứng làm mẫu Trung tính.
3. Nếu mỗi người có nhiều bản thu, đặt các tệp vào thư mục mang tên người nói. Với ví dụ dưới đây, chọn thư mục **Giọng đọc**.

```text
Giọng đọc/
├── Mai/
│   ├── neutral.wav
│   ├── neutral-2.wav
│   └── happy.wav
└── Nam/
    └── Trung tính.wav
```

Mẫu chính có tên `neutral` hoặc `Trung tính`. Đánh số các mẫu Trung tính tiếp theo như `neutral-2.wav`. Tên mẫu cảm xúc có thể là `happy` / `Vui`, `sad` / `Buồn` hoặc `angry` / `Giận`. Có thể dùng WAV trực tiếp hoặc dùng MP3, M4A, FLAC, OGG khi đã cài FFmpeg.

4. Kiểm tra tên và số mẫu trong danh sách xem lại. Sửa tên trùng hoặc bỏ qua dòng cần chuẩn bị lại, rồi bấm lưu. Studio hiển thị kết quả từng giọng. Sau khi sửa lỗi, bạn chỉ cần thử lại những dòng chưa lưu.

#### Sửa và xóa giọng

Chọn người nói trong thư viện để xem các mẫu đã có. Bấm **Nghe thử** để nghe giọng chính.

- Bấm **Sửa giọng** để đổi tên, chọn mẫu Trung tính chính khác, thay cả nhóm mẫu Trung tính hoặc thêm, thay, gỡ từng mẫu cảm xúc. Khi chỉ đổi tên, bạn có thể lưu ngay. Các vai đang sử dụng vẫn nhận đúng giọng.
- Bấm **Xóa giọng** và xác nhận tên người nói. Nếu giọng đang được gán cho vai, nằm trong danh sách giọng cho phép hoặc được dùng ở một lần chạy đã lưu, Studio sẽ báo dự án liên quan. Một giọng xóa thành công được lưu trữ dưới `omnivoice-voices/.deleted-presets/`.

Studio vẫn đọc được các thư mục đặt tay theo tên tệp WAV chuẩn (`neutral.wav`, `neutral-2.wav`…, `happy.wav`, `sad.wav`, `angry.wav`) và các thư mục UUID cũ chứa `reference.wav` cùng `voice.json`. Các phân vai tiếp tục dùng mã giọng đã lưu. **Nghe thử** phát mẫu có sẵn hoặc nạp mô hình để tổng hợp nếu giọng chưa có mẫu nghe.

Cơ chế mẫu cảm xúc trên worker OmniVoice:

- Khi tạo audio, worker tự động chọn mẫu theo nhãn `emotion` trong kịch bản cho riêng lời thoại (người dẫn chuyện và độc thoại nội tâm giữ giọng đã gán), không mở hộp thoại và không thêm bước duyệt. Nếu thiếu cảm xúc tương ứng, ứng dụng rơi về mẫu `neutral`, rồi về giọng nền và ghi thống kê từng chương trong nhật ký tiến trình.
- Mẫu cảm xúc lưu tách biệt theo từng nhãn cảm xúc và có cache riêng cho từng mẫu. Thiếu mẫu cảm xúc không chặn việc xuất MP3, còn kịch bản cũ giữ nguyên nhãn sẵn có mà không gọi lại LLM. OmniVoice bản đang cài chưa hỗ trợ tạo mẫu `angry`, `sad`, `happy` bằng lệnh thiết kế giọng nên ứng dụng không tự sinh các mẫu đó. Độ diễn xuất và độ giữ giọng thực tế vẫn cần nghe đánh giá.
- Về thông số tổng hợp, OmniVoice gom các clip chưa có WAV theo độ dài văn bản thành từng batch tối đa 8 clip (vẫn ghép đúng thứ tự, giữ khoảng nghỉ, dùng lại cache; bấm tạm dừng sẽ dừng ngay worker TTS của tác vụ, bỏ batch đang dở và giữ nguyên các clip đã hoàn tất trước đó cùng MP3 cũ; batch lớn tốn thêm VRAM nhất là khi câu dài). Ứng dụng tắt `denoise`, dùng `guidance_scale=2.3`, giữ khoảng nghỉ tự nhiên trong mẫu tham chiếu và bỏ bước cắt im lặng/fade đầu cuối để tránh cụt âm cuối. Cấu hình này phù hợp với mẫu giọng sạch; WAV sinh bằng cấu hình cũ không được tái sử dụng và MP3 cũ chỉ đổi khi bạn chạy lại bước audio.

## Kết nối AI, cơ chế kiểm tra và giới hạn kỹ thuật

### Quyền gửi dữ liệu AI và lưu trữ cục bộ

Dữ liệu sách, kịch bản và bản dịch nằm trong thư mục dự án trên máy (`project.db`, bản sao nguồn trong `source/`). Cấu hình chung của bản web lưu tại `<library_dir>/web-settings.json` (không chứa bí mật). Khóa API được lưu trong **Windows Credential Manager** theo URL máy chủ đã chuẩn hoá, không ghi vào `web-settings.json` và không ghi vào thư mục dự án.

Ứng dụng chỉ gửi văn bản lên máy chủ AI sau khi bạn đồng ý trong hộp thoại cấp quyền cho đúng địa chỉ máy chủ đó. Không bao giờ cấp quyền AI ngầm. Nếu đổi sang máy chủ khác, ứng dụng hỏi lại quyền trước khi gửi. Thao tác thử kết nối AI chỉ gửi một mẫu kiểm tra ngắn, không chứa nội dung truyện.

Khi bạn bắt đầu xử lý, máy chủ AI nhận toàn bộ văn bản tập EPUB/PDF để quét nhân vật và ngôi kể, sau đó nhận từng chương cùng ngữ cảnh cần thiết (danh bạ nhân vật, thuật ngữ, quy tắc xưng hô và tóm tắt có giới hạn của tập trước nếu là bộ nhiều tập). Toàn bộ bước tạo giọng bằng VieNeu, Kokoro hoặc OmniVoice chạy cục bộ trên máy; các tệp WAV mẫu của OmniVoice nằm tại `omnivoice-voices/` và không gửi lên máy chủ chat.

### Thông số kết nối AI

Các thông số kết nối AI được quản lý trực tiếp trong thẻ **Kết nối AI** của trang **Cài đặt** (gồm Base URL, Mô hình, Khóa API, và mục mở rộng **Nâng cao**: Định dạng phản hồi `prompt`/`json_schema`, Mức suy luận `low`/`medium`/`high`, Số chương dịch đồng thời `1–8`, hộp kiểm **Nhận phản hồi từng phần (SSE)**, và **Đơn giá vào / 1K token** cùng **Đơn giá ra / 1K token** — giá trị `0..1000`, làm tròn tối đa 4 chữ số thập phân, tính trên mỗi 1.000 token chứ không phải 1 triệu token; thẻ **Trạng thái & Token** hiện hiển thị trực tiếp số token Vào / Ra / Tổng từ `token-usage.db`). Cấu hình lưu riêng trong SQLite của dự án đang mở, kèm tùy chọn lưu làm mặc định cho dự án mới trong `<library_dir>/web-settings.json`:

| Thông số | Giá trị và hành vi |
| --- | --- |
| Endpoint | Gọi `/chat/completions` dựa trên Base URL có đường dẫn phiên bản (ví dụ `http://127.0.0.1:8000/v1`). |
| Timeout chờ dữ liệu | Mặc định 300 giây cho mỗi lần chờ dữ liệu, kể cả khi đọc stream; không có giới hạn idle riêng 60 giây hay giới hạn tổng thời gian stream. |
| Nhận phản hồi từng phần (SSE) | Áp dụng cho thử kết nối và các lượt chạy sau khi lưu. Dự án chưa lưu lựa chọn này mặc định bật với `9router.sondoan.dev` và tắt với máy chủ khác. Chấp nhận `[DONE]` hoặc đóng kết nối sau `finish_reason: "stop"`, rồi kiểm tra đủ JSON mới lưu. |
| Giới hạn dữ liệu SSE | Tách riêng giới hạn 16 MiB cho nội dung kết quả; các gói `reasoning_content` và khung SSE bao ngoài không chiếm hạn mức này. Vượt giới hạn truyền hoặc nội dung quá lớn sẽ bị chặn và không tự gửi lại. |
| Mức suy luận (`reasoning_effort`) | `low`, `medium` (mặc định) hoặc `high`, gửi cho mọi request chat gồm cả thử kết nối (cần mô hình và máy chủ hỗ trợ). Mức cao hơn có thể tốn nhiều token và thời gian hơn. |
| Giới hạn đầu ra (`max_tokens`) | Gửi cố định `max_tokens: 131072` (tương đương 128k) cho mọi request chat, **kể cả lượt `Thử kết nối AI`**. Máy chủ và mô hình phải chấp nhận tham số này cùng kích thước nguồn thực tế (gồm quét trước toàn tập và xử lý nguyên chương). Nếu nhận `finish_reason: "length"` hoặc vượt giới hạn mô hình, ứng dụng từ chối kết quả bị cắt và dừng ngay — không tự chia nhỏ ngầm và không tự gửi lại; cần đổi mô hình/máy chủ hoặc giảm phạm vi trước khi chạy lại. |
| Số chương đồng thời | Mặc định 3, chỉnh từ 1 đến 8 cho EPUB/PDF sau khi pre-scan xong (mỗi worker dùng kết nối SQLite riêng và khóa khi ghi danh bạ/tiến độ). TXT chạy tuần tự để chương sau dùng danh bạ đã xác nhận của chương trước. |
| Đổi mô hình hoặc máy chủ | Đổi mô hình, máy chủ, định dạng JSON hay streaming không làm mất bản pre-scan còn hợp lệ của phiên bản đang mở (kể cả bản lưu từ phiên bản trước). Chạy tiếp dùng cấu hình mới cho phần còn dở; chỉ cần quét lại khi đổi nguồn, tạo phiên bản mới hoặc chạy lại cả bước/tập. Máy chủ mới vẫn cần cấp quyền gửi. |
| Tương thích 9router | Gửi cấu trúc JSON ngay trong hướng dẫn cho mô hình kể cả ở chế độ `json_schema`, tự bỏ khung Markdown bao ngoài trước khi đọc JSON, vẫn từ chối dữ liệu sai cấu trúc. |

### Phân đoạn toàn chương và dịch theo nhóm

Studio phân tích toàn chương trước khi dịch. Bản đọc nguyên tác bỏ qua bước dịch.

1. Lượt **Phân đoạn** trả ranh giới câu, loại đoạn, người nói, người nghe, cảm xúc và bằng chứng (không trả bản dịch). Output dùng mã ngắn riêng từng request như `c1`, `c2`, `n` rồi ứng dụng mở rộng về ID thật trước khi kiểm tra và lưu. Mô hình có thể lược bỏ cảm xúc `neutral`, người nghe chưa rõ và các mảng dữ kiện/bí danh/nghỉ rỗng. Nếu pre-scan đã chốt POV cho chương, mô hình không cần lặp POV ở từng đoạn, nhưng nếu trả thêm thì phải khớp đầy đủ.
2. Bước **Dịch** chỉ trả `id` và `text_vi` cho các phân đoạn đã chốt. Chương ngắn có thể dịch trong một lượt. Với chương dài, Studio dịch tuần tự từng nhóm, thường khoảng 40 đoạn, tối đa 50. Studio ưu tiên ranh giới cảnh và tránh ngắt hội thoại. Nhóm có thể nhỏ hơn khi văn bản dài. Một đoạn đã gán vai luôn được giữ liền mạch.

Studio vẫn đọc toàn tập khi quét trước và gửi đầy đủ các câu của chương khi phân tích. Khi đối chiếu nhân vật tạm, Studio giữ cả danh bạ và gửi các đoạn có liên quan, gồm những lần xuất hiện của tên, mô tả, bằng chứng và hai đoạn lân cận mỗi bên. Nếu không xác định được vị trí, bằng chứng quá dày hoặc chương ngắn, Studio gửi cả chương. Studio kiểm tra trích dẫn và danh tính trên nguyên tác đầy đủ.

Khi dịch, mỗi đoạn chỉ xuất hiện một lần cùng mã đoạn, người nói và thông tin cần thiết về người nghe, cảm xúc và góc nhìn. Studio giữ thuật ngữ, cách xưng hô, văn phong, bản sửa tay và ngữ cảnh tập, chương. Với chương dài, mỗi nhóm nhận các hồ sơ nhân vật được tham chiếu hoặc có tên, bí danh trong ngữ cảnh. Studio thường gửi 5 đoạn dịch liền trước và 5 đoạn nguyên tác tiếp theo, tối đa 10 mỗi phía khi lời thoại ngắn, có giới hạn độ dài. Khi đã có đủ văn bản dịch gần đó, Studio bỏ mẫu văn phong của chương trước. Các chương khác nhau vẫn có thể dịch song song.

Khi **Tạm dừng** hoặc gặp lỗi, bấm **Tiếp tục** để dùng lại nhóm hợp lệ và xử lý phần còn thiếu. Một nhóm bị từ chối có thể phải gửi lại và phát sinh phí. Nếu chưa rõ máy chủ đã xử lý yêu cầu hay chưa, Studio cần bạn xác nhận. **Chạy lại** là yêu cầu tạo kết quả mới. Bản dịch đã sửa tay được giữ nguyên. Studio chỉ áp dụng bản dịch mới sau khi ghép đủ nhóm trong chương.

Studio kiểm tra ID, số đoạn và nội dung trống. Nếu chỉ nhầm tên trường `text` thay cho `text_vi`, Studio chuẩn hóa tên trường rồi kiểm tra lại. Studio cũng so sánh độ dài nhiều đoạn liên tiếp để phát hiện dấu hiệu lệch lời. Phép kiểm tra này không đánh giá được đầy đủ nghĩa của bản dịch. Bạn vẫn có thể đối chiếu với nguyên tác trước khi tạo giọng đọc.

Nếu AI trả bản dịch theo từng câu nguồn thay vì từng phân đoạn, ứng dụng tự ghép theo ranh giới câu đã chốt (giữ nguyên người nói, POV và cảm xúc) khi và chỉ khi đủ mọi ID câu nguồn đúng thứ tự, không thiếu, không lặp và không có bản dịch rỗng. Phản hồi theo câu đã lưu do lỗi này cũng được kiểm tra lại khi bạn bấm tiếp tục nếu ngữ cảnh còn khớp; các trường hợp thừa hoặc thiếu ID khác vẫn bị từ chối.

<details>
<summary>Quy tắc thử lại mạng, sửa lỗi tự động (tối đa 4 lượt) và kiểm tra trước TTS</summary>

Khi phản hồi dịch có thêm đúng trường cấp cao nhất `invalid: false`, Studio bỏ cờ này rồi kiểm tra cấu trúc, ID, thứ tự, nội dung và độ khớp với nguồn như thường lệ. Cờ `invalid: true`, các giá trị sai kiểu và các trường lạ khác vẫn bị từ chối. Nút **Tiếp tục** áp dụng cùng quy tắc cho phản hồi đã lưu có ngữ cảnh còn khớp.

#### Lỗi kết nối và tạm dừng

Mỗi lần thiết lập kết nối có tối đa 20 giây cho DNS, TCP và TLS. Sau khi kết nối, thời gian chờ dữ liệu AI mặc định là 300 giây cho mỗi lần đọc. Một luồng SSE vẫn có thể chạy lâu hơn nếu dữ liệu tiếp tục về.

Khi tác vụ dừng vì lỗi AI, mở **Giọng & Xuất** để xem chương và nhóm bị ảnh hưởng. **Kết nối** đo thời gian thiết lập kết nối. **Chờ HTTP** đo thời gian từ lúc gửi xong đến lúc nhận phần đầu phản hồi hoặc gặp lỗi trong khi chờ. Nếu nhiều chương gặp lỗi cùng lúc, Studio liệt kê riêng từng yêu cầu còn lỗi, ưu tiên yêu cầu cần xác nhận. Mở lịch sử token để xem từng lần thử, kể cả những lần kết nối lại thành công.

Lỗi mạng trước khi gửi được tự thử lại tối đa 3 lần sau lần đầu, chờ 1 giây giữa mỗi lượt. Nếu yêu cầu đã gửi mà hết thời gian chờ hoặc mất kết nối, ứng dụng dừng và hỏi xác nhận trước khi gửi lại (áp dụng cho mọi máy chủ và mọi chế độ). Lỗi HTTP không tự thử lại.

Bấm **Tạm dừng** trên giao diện web sẽ chờ các yêu cầu AI đang mở hoàn tất và lưu mọi kết quả hợp lệ (kể cả phân vai) trước khi dừng. Nếu dừng đột ngột tiến trình máy chủ web (ví dụ `Ctrl+C` trong terminal), đoạn đã gửi nhưng chưa có kết quả sẽ ở trạng thái chưa rõ và cần xác nhận trước khi gửi lại ở lần chạy sau.

#### Sửa lỗi kịch bản (tối đa 4 lượt)

Tổng lượt tạo mới và sửa tự động giới hạn 4 lượt (mỗi lượt có thể tính phí). JSON sai cú pháp được sửa trực tiếp từ phản hồi đã nhận mà không gửi lại chương nguồn, và chỉ được chấp nhận nếu giữ nguyên mọi chuỗi và giá trị đã có, gồm toàn bộ bản dịch.

JSON đọc được nhưng sai trường hoặc ID chỉ gửi lại các trường được phép sửa, bảng mã nhân vật và tối đa 4 trích đoạn nguồn ngắn (không gửi lại cả chương, không cho sửa bản dịch). Mọi bản sửa đều qua kiểm tra đầy đủ schema, ID, POV, bằng chứng và độ phủ câu. Kết quả cần sửa và số lượt được lưu để tiếp tục sau khi tạm dừng, mở lại hoặc đổi mô hình. Phản hồi bị cắt hoặc lỗi không thể sửa an toàn sẽ dừng trước TTS. Nhật ký tiến trình ghi riêng thời gian kiểm tra dữ liệu và lưu kịch bản.

Khi ranh giới giữa lời kể và lời thoại bị trùng hoặc thiếu một câu, Studio đối chiếu với dấu thoại trong nguyên tác. Nếu xác định được trọn câu thoại, Studio chỉnh ranh giới ngay trên máy và có thể tách lời dẫn xen giữa hai câu thoại về giọng kể. Bấm **Tiếp tục** để kiểm tra lại phản hồi đã lưu khi ngữ cảnh còn khớp.

Nếu còn tối đa bốn vị trí chưa rõ, Studio có thể hỏi AI câu đó thuộc đoạn trước hay đoạn sau. Mỗi vị trí chỉ gửi câu đang xét và hai câu liền kề, mỗi câu tối đa 1.200 ký tự. Lượt hỏi này có thể tính phí. Studio giữ nguyên đoạn sửa tay và dừng nếu không thể xác định ranh giới an toàn. Mọi câu phải xuất hiện đúng một lần, theo thứ tự gốc, trước khi chuyển sang bước tiếp theo.

#### Kiểm tra người nghe (`addressee`)

Loại `character` phải đi kèm ID cá nhân; `group`, `self`, `unknown` phải để ID `null`. Ứng dụng tự chuẩn hóa không gọi AI khi `group` đi kèm mã đám đông hoặc `self` đi kèm đúng ID người nói. Các cặp mâu thuẫn khác được sửa riêng theo nguồn; ứng dụng không tự bỏ ID cá nhân hay sửa bản dịch. Lượt phân đoạn và lượt dịch có trạng thái chưa rõ và bộ đếm lượt sửa riêng.

#### Sửa căn cứ pre-scan (chung hạn mức 4 lượt)

Khi pre-scan thiếu trích dẫn nguyên văn hoặc thiếu bằng chứng cho tên/bí danh, ứng dụng giữ kết quả quét và chỉ yêu cầu bổ sung căn cứ cùng trích đoạn nguồn giới hạn (không gửi lại toàn chương hay toàn tập; không cho sửa tên, bí danh, dữ liệu nhân vật hay POV trong lượt này). Với lượt chạy thông thường, tạm dừng và mở lại vẫn tiếp tục sửa căn cứ. Khi chủ động chạy lại, Studio lưu mốc sau khi quét xong tập. Nếu ngắt giữa lúc sửa căn cứ, lần tiếp tục có thể cần quét lại tập đó.

#### Đối chiếu POV ngôi thứ nhất chưa rõ danh tính

POV ngôi một chưa rõ được giữ ở ngôi một với ID `null`, không đổi thành ngôi ba. Trước khi phân tích song song các chương, ứng dụng đối chiếu các POV còn thiếu với danh bạ đã hợp nhất và trích đoạn xuyên chương (dùng chung hạn mức 4 lượt của pre-scan). Chỉ POV chưa xác định mới được cập nhật khi có bằng chứng khớp nguồn, không suy diễn từ chương liền kề hoặc vì danh bạ chỉ có một tên.

Nếu vẫn chưa đủ căn cứ, ứng dụng giữ ID `null`, dùng vai người kể chung cho lời kể và độc thoại nội tâm (lời thoại vẫn giữ người nói riêng), ghi cảnh báo để duyệt và không tự tạo nhân vật hay gán giới tính.

#### Đề xuất giọng từ danh mục (tối đa 4 lượt)

Lượt AI đề xuất giọng trong bước **3. Gán giọng** tự động thử lại lỗi lược đồ/JSON tối đa 4 lượt (cơ chế tương tự cũng áp dụng với dữ liệu từ phiên bản cũ). Hết lượt sẽ báo lỗi và giữ nguyên các giọng đã lưu.

#### Kiểm tra trước TTS

Trước khi gọi bộ đọc cục bộ, ứng dụng kiểm tra lại toàn bộ kịch bản và bản dịch. Thiếu dải nguồn, bản dịch thiếu hoặc cũ, hay yêu cầu đối chiếu chưa hoàn tất đều chặn tạo audio; bước tạo âm thanh không gọi AI để âm thầm sửa người nói.

</details>

## Thống kê token và tệp log lỗi

### Xem thống kê token

Trong **Cài đặt → Trạng thái & Token**, mở **Lịch sử từng lần chạy**. Mặc định, thẻ **Lần sản xuất** cộng token của các lần thực thi cùng phạm vi. Nhấn tên bước để lọc yêu cầu hoặc mở danh sách lần thực thi để tra từng lần bắt đầu, tạm dừng và tiếp tục. Nhấn **Đối chiếu** ở một lần sản xuất khác để xem A và B. Dùng **Từng lần chạy** nếu muốn đối chiếu riêng từng tác vụ, bao gồm cả lượt thử kết nối AI. Nhấn **Làm mới** để cập nhật tác vụ đang chạy.

- Mỗi lần khởi động tác vụ có mã thực thi riêng. Khi làm từng bước hoặc **Tiếp tục** sau lỗi, Studio cộng vào lần sản xuất đang mở của cùng phiên bản, ngôn ngữ, tập và các chương được bật. Chạy lại một bước, chạy từ một bước tới cuối hoặc chạy lại toàn bộ đều mở một lần sản xuất mới. Chạy lại một bước kết thúc ngay sau bước đó. Quy trình đầy đủ kết thúc khi ghép xong.
- Nếu đang chạy lại mà bị gián đoạn, chọn đúng tập và ngôn ngữ rồi bấm **Tiếp tục** để thực hiện phần còn lại trong cùng lần sản xuất. Chọn **Chạy lại** lần nữa sẽ bắt đầu lượt mới. Yêu cầu AI chưa rõ kết quả vẫn cần xác nhận gửi lại. Các lượt cũ có mã tác vụ nhưng thiếu mã lần sản xuất được hiển thị riêng để tránh cộng nhầm.
- Thời lượng của một lần sản xuất cộng thời gian thực thi từng tác vụ, bỏ qua khoảng chờ giữa hai tác vụ. Chọn hai lần chạy cùng phạm vi và kiểm tra số yêu cầu trước khi so sánh. Cột chênh lệch lấy B trừ A, phần trăm tính trên A khi A lớn hơn 0. Nếu một bước chỉ chạy ở một bên, còn đang chạy hoặc thiếu số liệu, cột này hiện `—`.
- Một bước cục bộ hoặc dùng lại kết quả có thể có 0 yêu cầu. Lượt chưa gửi được ghi riêng. Phản hồi bị từ chối vẫn tính token nếu máy chủ đã báo. Dấu `*` đánh dấu số liệu chưa đầy đủ. Token suy luận nằm trong đầu ra, token cache nằm trong đầu vào. Studio không cộng thêm hai phần này vào tổng.
- Trong bảng yêu cầu, mở **Mã yêu cầu** để tra cùng mã trong log lỗi. Mở ô **Kích thước** để xem số ký tự của các phần đã đo. Số ký tự không cho biết chính xác số token máy chủ sẽ tính.

Mỗi lượt tạo mới hoặc sửa lỗi được ghi một dòng riêng trong `token-usage.db` (đặt trong thư mục thư viện), gồm thời điểm UTC, loại yêu cầu, mô hình/máy chủ, mã `request_id` cục bộ (không gửi ra máy chủ), chương/unit và số token máy chủ báo, kèm các mốc thời gian chuẩn bị, kết nối/TLS, gửi, chờ header, nhận và đọc JSON/schema. Mốc token đầu của SSE tính từ lúc bắt đầu yêu cầu và có thể là token suy luận; các mốc này không cộng trực tiếp với nhau.

Lịch sử được lưu chung cho thư viện, gồm cả tên sách và tiêu đề chương. Bộ đếm không lưu văn bản đoạn truyện, bản dịch, chỉ dẫn gửi AI hay khóa API. Các yêu cầu cũ thiếu mã lần chạy vẫn nằm trong tổng thư viện và được đếm riêng. Studio không tự gán chúng cho một lần chạy mới.

### Đọc tệp log lỗi AI

Mỗi dự án ghi nhật ký lỗi AI vào tệp `chat-errors.jsonl` đặt cạnh `project.db`. Mỗi lượt lỗi của pre-scan, kịch bản và phân vai đều được ghi riêng (gồm cả lỗi schema xảy ra trước một lượt thử lại thành công), kèm `request_id` để tra đúng lượt gọi.

Log có `validation_path` (vị trí trường lỗi khi xác định được), `validation_code` và mã lý do cố định gồm `coverage`, `temp_identity`, `pov`, `addressee`, `identity`, `alias`, `evidence`. Các trường metadata này không chứa prompt, trích dẫn truyện hay giá trị ID gây lỗi.

Nếu máy chủ có trả nội dung HTTP, `response_file` trỏ đến tệp riêng trong thư mục `error-responses/` (gồm cả lỗi phân vai và thiết kế giọng không gắn với một chương), lưu tối đa 1 MiB đầu dữ liệu HTTP kèm cờ `response_truncated` nếu bị cắt. Khi bản HTTP bị cắt nhưng đã nhận được nội dung kết quả, `response_content_file` lưu riêng toàn bộ nội dung kết quả để phần suy luận hoặc khung SSE không che mất JSON cần kiểm tra.

Thư mục `error-responses/` có thể chứa nguyên văn truyện hoặc chi tiết nội bộ từ máy chủ; hãy kiểm tra trước khi chia sẻ tệp ra ngoài. Bạn có thể xóa thư mục này mà không ảnh hưởng tiến trình dự án. Ứng dụng không lưu request hay header, và không tạo tệp cho lượt thành công, lỗi cũ hay lỗi không có nội dung trả về.

## Hiện trạng kiểm chứng và mẫu đối chiếu cục bộ

Trước khi gỡ bỏ bản đóng gói desktop EXE, lõi xử lý đã chạy qua ca tạm dừng và mở lại 3 chương với máy chủ loopback (máy chủ nhận đúng 6 yêu cầu, không có yêu cầu nào bị gửi lại). Với VieNeu, đổi giọng của một vai sau khi mở lại bản chép dự án chỉ tạo lại MP3 của chương chứa vai đó.

Với bản web Studio cục bộ hiện hành (sau khi gỡ bỏ bản EXE desktop, chế độ Nhanh/Chuyên nghiệp và toàn bộ các tệp controller JS thuần rời cũ sang ứng dụng React 19 dạng ES module trong `frontend/src/` đóng gói vào `src/story_audiobook/web/static/studio-react.js` và phục vụ tại `/assets/studio-react.js`), bộ kiểm thử tự động (`pytest` và `scripts/test-web-e2e.ps1`) kiểm chứng trên fixture cục bộ (không gọi AI thật và không đụng thư viện người dùng): bảo mật loopback/Host/Origin/CSRF, giới hạn upload EPUB/PDF, tương thích Windows Known Folder và `winreg` cũ, lưu cấu hình `web-settings.json` không ghi plaintext secret và chẩn đoán gọn khi tệp cấu hình web bị lỗi cú pháp lúc khởi chạy, quy trình 5 bước Studio thống nhất (`1. Phân tích` → `5. Ghép audio`), khung đọc bản dịch chỉ xem phân trang cửa sổ & đối chiếu song song chỉ đọc ở bước 2, phân vai & nghe thử giọng cục bộ ở bước 3, quản lý thư viện giọng OmniVoice (thêm từng giọng/nhiều giọng, xem chi tiết, sửa/xóa có bảo vệ đang dùng), đổi tên dự án & bỏ qua/đưa vào lại chương (`PATCH`), xóa dự án an toàn trên Windows, chống ghi nhầm phiên bản chạy đa tab, giữ đúng mục tiêu đã đóng băng trong hộp thoại xác nhận AI/chạy lại chưa rõ kết quả (`retry_token`) khi chuyển dự án, hệ thống Sakuga VFX & 9 component dùng chung tuân thủ CSP `style-src 'self'`, và kiểm thử trình duyệt thật Chrome/Edge qua CDP.

Các kết quả này chưa thay cho việc nghe duyệt chất lượng dịch tiếng Anh sang tiếng Việt, tiếng Quan thoại sang tiếng Việt, ca chạy 300.000 ký tự hay kiểm thử trên máy Windows sạch.

Thư mục `example/` nằm trong `.gitignore` nên không có trên GitHub; các tệp mẫu sau chỉ tồn tại trên máy phát triển.

Với mẫu VieNeu bốn vai tiếng Việt, mở tệp âm thanh `example/vieneu-acceptance.vi.mp3` cùng nguyên văn `example/vieneu-acceptance.vi.txt`. Thứ tự giọng cần nghe đối chiếu là: người kể, bà Hạnh, con bà Hạnh, người kể, người chưa xác định, người kể. FFmpeg giải mã được tệp; phát âm và chuyển vai vẫn cần người nghe duyệt.

Hai cảnh tiếng Anh và tiếng Quan thoại đã được phân tích và dịch bằng `hermes` (mỗi cảnh có 8 đoạn) để đọc và nghe duyệt trước ca 300.000 ký tự:

| Cảnh | Nguyên văn | Hồ sơ | Bản dịch Việt | MP3 tiếng Việt |
| --- | --- | --- | --- | --- |
| Tiếng Anh | `example/acceptance.en.txt` | `example/hermes-review/en/profile.md` | `example/hermes-review/en/translation.vi.txt` | `example/hermes-review/en/audio/vi/0001.mp3` (29,76 giây) |
| Quan thoại | `example/acceptance.zh.txt` | `example/hermes-review/zh/profile.md` | `example/hermes-review/zh/translation.vi.txt` | `example/hermes-review/zh/audio/vi/0001.mp3` (34,32 giây) |

Khi đối chiếu hai cảnh này, kiểm tra Cáo Nhỏ là Tom, Tiểu Mãn là A Thành và hai người con đổi cách xưng hô khi nói với mẹ hoặc người ngoài. Câu dặn đừng bật hoặc khêu đèn dùng giọng Phạm Tuyên cho vai chưa xác định. Người kể dùng Thiện Minh, hai người mẹ dùng Ngọc Huyền và hai người con dùng Hải Đăng. FFmpeg đã giải mã được cả hai MP3; cả hai mẫu chưa được nghe duyệt và chưa có audio bản gốc tiếng Anh hay tiếng Quan thoại.

## Chạy từ mã nguồn và kiểm tra

Trong thư mục `StoryAudiobook`, dùng Python 3.11 hoặc 3.12 bản x64:

```powershell
py -3.12 -m venv .venv
.venv\Scripts\python -m pip install -e '.[dev]'
.venv\Scripts\python -m story_audiobook
```

Lệnh tương đương:

```powershell
.venv\Scripts\story-audiobook
.venv\Scripts\python -m story_audiobook.web
```

Trong VS Code, chọn interpreter `.venv\Scripts\python.exe` để Pylance nhận đúng các thư viện của ứng dụng. Không cần cài PyTorch hay các bộ đọc TTS vào `.venv` chính chỉ để chạy web hoặc kiểm tra kiểu, vì worker TTS chạy bằng môi trường Python độc lập trong `runtime/`.

Chạy kiểm tra mã nguồn, kiểm tra kiểu tĩnh và kiểm thử E2E giao diện web (trên máy phát triển, cài sẵn `npm ci` với Node.js `>= 22` ở thư mục gốc dự án — dùng một tệp `package-lock.json` chung cho workspace `frontend/`; chạy `npm run build` ở thư mục gốc hoặc trong `frontend/` khi cần dựng lại giao diện — để kiểm tra cú pháp nguồn React/ESM trong `frontend/src/` và cung cấp fixture `esbuild` cho bộ kiểm thử; người dùng cài wheel Python không cần Node.js hay `npm`):

```powershell
npm ci
npm run build
.venv\Scripts\python -m pytest
.venv\Scripts\python -m ruff check src tests
.venv\Scripts\python -m mypy src
.venv\Scripts\python -m pyright --pythonpath .venv\Scripts\python.exe src
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\test-web-e2e.ps1 -IncludeHttpRegression
```

Sau refactor sang bản web thuần, dự án đã gỡ bỏ hoàn toàn đóng gói EXE (`PyInstaller`) cùng các phụ thuộc giao diện desktop (`PySide6`, `PySide6-Fluent-Widgets`). Gói phân phối Python (`story-audiobook 0.1.1`, yêu cầu `fastapi>=0.115,<1`, `uvicorn>=0.32,<1`, `pypdf>=6.21.4,<7`) đóng gói đầy đủ tài nguyên web React/Tailwind dựng sẵn cục bộ trong `story_audiobook/web/static/` (phục vụ công khai qua `/assets/`, chạy offline không cần Node.js hay npm) cùng [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) (trong `.dist-info/licenses/`) và các tệp giấy phép `sakuga-fx.LICENSE.txt`, `fonts/nunito.OFL.txt`, `fonts/ibm-plex-mono.OFL.txt`.
