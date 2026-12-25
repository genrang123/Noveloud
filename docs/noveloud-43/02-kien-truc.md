# Noveloud 43 · Kiến trúc đề xuất

[Phạm vi](01-san-pham.md) · [Kế hoạch và kiểm thử](03-ke-hoach.md) · [Màn hình](04-giao-dien.md)

Tài liệu này mô tả thiết kế trước lập trình. Các tên kiểu và bảng mới là đề xuất kỹ thuật. Mốc đối chiếu là cây Native 42 trong workspace, không lấy mã WebApp làm nền tích hợp.

## Điểm nối đang có ở 42

| Mã hiện hành trong [native](../../native) | Hành vi cần giữ | Việc phải đổi |
|---|---|---|
| [quick.rs](../../native/crates/app/src/quick.rs), [studio/setup.rs](../../native/crates/app/src/studio/setup.rs) | Đọc danh sách OmniVoice Native trực tiếp và lọc ngôn ngữ | Tách danh sách nguồn khỏi danh sách engine cục bộ. Không khởi chạy Python cho nguồn API. |
| [production.rs](../../native/crates/app/src/production.rs) | Recipe, Plan, Batch, giữ tệp trùng tên và kiểm revision | Chốt nguồn, model, ngôn ngữ, giọng và thông số khi xếp hàng, kể cả với mỗi sách trong lô. |
| [casting.rs](../../native/crates/app/src/casting.rs), [studio/ensemble.rs](../../native/crates/app/src/studio/ensemble.rs) | Mã giọng tạm, bảo vệ vai chính, giữ khóa và POV | Thay lấy danh mục từ worker bằng truy vấn nguồn. Dùng ID ổn định, bỏ chỉ số dòng khi lưu. |
| [studio/translation.rs](../../native/crates/app/src/studio/translation.rs), [studio.rs](../../native/crates/app/src/studio.rs) | Lưu bản dịch trước khi tạo bản riêng để đọc | Mang lựa chọn TTS từ lúc Bắt đầu dịch. Không dùng cấu hình gần nhất tại lúc dịch xong. Bỏ điều kiện phải có engine cục bộ cho nhánh API. |
| [jobs.rs](../../native/crates/app/src/jobs.rs), [incoming.rs](../../native/crates/app/src/incoming.rs) | Render, PartSynth, LazyWorkerSynth, Clips, nghe thử | PartSynth hiện nhận một đoạn. Thêm bước lập kế hoạch trước vòng tổng hợp để gộp câu và giữ ánh xạ về văn bản. Chỉ tạo worker ở nhánh Local. |
| [reader-queue](../../native/crates/queue/src/lib.rs), [studio/tasks.rs](../../native/crates/app/src/studio/tasks.rs) | Khóa phiên, generation, kiểm dự án, lượt gửi chưa rõ, xóa theo dự án | Mở rộng sổ lần gửi cho TTS. Không dùng nút Tiếp tục như quyền gửi lại. |
| [chapter_cache.rs](../../native/crates/app/src/jobs/chapter_cache.rs), [export](../../native/crates/export/src/lib.rs) | FLAC chương, bảo vệ việc dở, xuất lại, FFmpeg | Dấu nhận diện giọng API thay model cục bộ. Chỉ khi thiếu cache và được phép mới kết nối để tổng hợp. |
| [studio/connections.rs](../../native/crates/app/src/studio/connections.rs), [credentials.rs](../../native/crates/history/src/credentials.rs) | Hồ sơ LLM hiện có và kho bí mật Windows | Để nguyên kết nối LLM. Khóa TTS phân biệt theo kết nối và từng khóa, không chỉ theo endpoint. |

## Luồng xử lý mới

1. Slint hiển thị dữ liệu đã lưu. Thao tác gửi lệnh cho Rust. Công việc đọc danh mục, mạng, giải mã và ghép chạy ngoài luồng giao diện. Kết quả mang ID kết nối, phiên bản cấu hình và ID yêu cầu giao diện. Bỏ kết quả về muộn sau khi đổi sách, nguồn hoặc ngôn ngữ.
2. Rust lưu lựa chọn dưới dạng `Local { engine, device }` hoặc `Api { connection_id, provider, model_id, settings_revision }`. Một công việc chỉ có một nhánh. Recipe 42 thiếu trường mới phải đọc thành Local như cũ. Không biến tác vụ 42 thành tác vụ trả phí khi khởi động lại.
3. Trước khi chạy, kiểm văn bản hiệu lực, đích xuất, công cụ, nguồn và quyền. Cho phép đóng gói hoàn toàn từ cache hợp lệ kể cả khi mất kết nối. Nếu cần API, hiển thị tên kết nối thực tế trước hành động bắt đầu. Không kiểm ngân sách, không gửi sách để thử.
4. Một giọng đi thẳng đến lập kế hoạch đọc. Nhiều giọng chạy phân tích trên đúng văn bản cuối, khôi phục phân vai hợp lệ rồi chỉ phân vai còn thiếu. Dịch tự động lưu bản dịch và đích EPUB trước, tạo tác vụ Audio con một lần theo ID công việc cha và revision bản dịch. Sau crash, đối chiếu tác vụ con trước khi tạo mới. Không đọc từ EPUB công khai có thể đã bị thay.
5. Tách theo chương, lượt nói, giọng, cảm xúc và khoảng nghỉ bắt buộc. Chỉ gộp các phần liên tiếp cùng giọng và chế độ đọc. Tính giới hạn bằng đúng đơn vị của API sau khi thêm chỉ dẫn được phép. Không cắt đôi từ, ký tự tổ hợp hay dấu điều khiển. Nếu một đơn vị không thể chia an toàn, dừng trước khi gửi. Không gửi văn bản liền kề, không gửi transcript trước trong phiên Realtime, không gắn ID nối ngữ điệu. Mỗi yêu cầu một giọng.
6. Tạo danh sách phần theo thứ tự cố định. Nhận kết quả có thể khác thứ tự, ghép theo chỉ số. Lưu ánh xạ phần đến chương, đoạn, khoảng ký tự và khoảng nghỉ. Nếu API không trả mốc thời gian đáng tin cậy, chỉ công bố mốc đã biết ở cấp phần hoặc chương. Không tự tạo timestamp câu như dữ liệu đã đo.
7. Từng tệp âm thanh đi qua kiểm tra, ghi vào vùng tạm cùng ổ, đồng bộ đĩa, đổi tên nguyên tử và ghi checkpoint. Ghép FLAC chương, chuẩn hóa âm lượng và xuất thành phẩm có bìa, metadata, mục lục hoặc MP3 đánh số. Chỉ dọn đầu vào tạm sau khi xác minh đầu ra.

## Nguồn, model và giọng

Đề xuất module Rust `reader-tts-api` cho giao thức, xác thực và phân loại lỗi. Ứng dụng sở hữu hàng đợi, lưu trữ và điều phối. Adapter mô tả khả năng của **từng model** gồm ngôn ngữ, cơ chế danh mục, điều khiển được hỗ trợ, giới hạn đầu vào, định dạng, giao thức, phiên bản, giới hạn đồng thời, trạng thái từ xa và khả năng lấy lại kết quả. UI chỉ hiện tùy chọn phù hợp. Không đưa giao thức vào màn Tạo Audio.

| Nguồn | Danh mục và giao thức | Quy tắc riêng |
|---|---|---|
| [ElevenLabs](https://elevenlabs.io/docs/api-reference/voices/search) | `GET /v2/voices` có phân trang, [model](https://elevenlabs.io/docs/api-reference/models/list), [giọng công khai](https://elevenlabs.io/docs/api-reference/voices/voice-library/get-shared), [tổng hợp](https://elevenlabs.io/docs/api-reference/text-to-speech/convert) | `xi-api-key`. Không dùng Dialogue. Chỉ dùng tham số được model nhận. Không gửi speed hoặc style cho [v4](https://elevenlabs.io/docs/overview/capabilities/text-to-speech/eleven-v4). Giọng công khai cần quyền bổ sung thì hướng dẫn người dùng mở dịch vụ, không tự thay đổi tài khoản. |
| [MiniMax](https://platform.minimax.io/docs/api-reference/voice-management-get) | `POST /v1/get_voice` với `voice_type=all`, [HTTP](https://platform.minimax.io/docs/api-reference/speech-t2a-http), [async](https://platform.minimax.io/docs/api-reference/speech-t2a-async-create), [WebSocket](https://platform.minimax.io/docs/api-reference/speech-t2a-websocket-bidi) | Bearer. Kiểm cả mã lỗi trong JSON. Chỉ chọn cảm xúc có trong enum model. Ví dụ không dùng whisper cho dòng 2.8 khi tài liệu không hỗ trợ. Kiểm polling riêng với giới hạn tạo. |
| [OpenAI](https://developers.openai.com/api/docs/guides/text-to-speech) | Giọng tích hợp theo tài liệu model. Không giả định có API liệt kê mọi giọng. Ưu tiên [Realtime](https://developers.openai.com/api/docs/guides/realtime) theo hướng dẫn chuyển đổi. | [Thông báo ngừng hỗ trợ](https://developers.openai.com/api/docs/deprecations) ghi 06/01/2027 cho tts-1, tts-1-hd và gpt-4o-mini-tts. Không gửi model Realtime tới `/audio/speech`. Tách phiên để tránh giữ ngữ cảnh hoặc nhầm giọng. Chỉ bật đường đọc dài sau kiểm chứng đọc nguyên văn trên mẫu tổng hợp. |
| [Google Gemini TTS](https://ai.google.dev/gemini-api/docs/speech-generation) | Danh sách dựng sẵn theo model và [danh mục mở rộng](https://aistudio.google.com/api-reference/voices/list-voices) khi có quyền. | Dùng khóa trong header. Phân biệt API Gemini với Google Cloud TTS. Tách hướng dẫn khỏi bản đọc theo phiên bản. Lấy định dạng PCM, tần số và số kênh từ hợp đồng model. |
| Máy chủ OpenAI Compatible tự triển khai | Base URL do người dùng khai báo, khóa tùy chọn. `POST /audio/speech` tương đối với base, kể cả khi base đã có `/v1`. Hỗ trợ danh mục nếu có, như [LocalAI](https://localai.io/docs/features/text-to-audio/). | Không mặc định mọi máy chủ có `/audio/voices`. Chỉ cho đường dẫn danh mục cùng origin ở phần nâng cao. Hỗ trợ ID chuỗi, đối tượng có ID/tên và CSV/JSON danh sách. Không nhập header tùy ý, mã, proxy hoặc mẫu request. |

Các tài liệu trên là căn cứ thiết kế, cần kiểm tra lại model đang hoạt động và quyền trước khi phát hành. Không dùng tên model minh họa trong Figma làm giá trị mặc định cố định. Chọn model còn hỗ trợ, đúng ngôn ngữ, độ ổn định với sách dài và tốc độ hợp lý. Không thay model của dự án đã lưu khi đổi mặc định.

### Hợp nhất danh mục và quyền

- Danh mục dịch vụ → Giọng của tôi → tập hợp tương thích cho sách. Lọc theo nguồn, model, ngôn ngữ BCP-47, quyền truy cập, trạng thái lưu và cờ cho AI. Giọng tự chọn chỉ lấy hồ sơ gốc, không đếm mẫu cảm xúc thành giọng riêng. Giọng chưa rõ đặc điểm vẫn có thể chọn thủ công khi xác nhận được ngôn ngữ. Metadata sửa tay không vượt qua giới hạn cứng của model.
- Khử trùng theo nhà cung cấp, phạm vi định danh và Voice ID. Cùng tên không đủ để gộp. Không gộp ID riêng của hai tài khoản nếu nhà cung cấp không bảo đảm chúng cùng một giọng. Hợp nhất quyền để hiển thị, lấy **giao quyền** trên cả bộ giọng và model để thực thi. Nếu không khóa nào dùng được toàn bộ, dừng trước tổng hợp. Không chia vai qua nhiều tài khoản để lách điều kiện.
- Phân trang đến hết, chặn vòng lặp token và trùng trang. Ghi từng khóa vào vùng tạm theo phiên đồng bộ. Chỉ thay ảnh chụp danh mục khi thành công trọn vẹn. Lỗi 401, mạng hoặc trang thiếu không được hiểu là xóa giọng. Giữ thông tin gốc tách khỏi tên và đặc điểm do người dùng sửa.
- Khóa ghi nhớ gồm kết nối, model và ngôn ngữ. Sách mới nhớ nguồn dùng gần nhất, kiểm tương thích trước khi điền lại. Lần đầu chưa có lịch sử, đề xuất nguồn cục bộ khả dụng hoặc mời thêm kết nối. Không tự chuyển từ cục bộ sang dịch vụ tính phí. Nguồn không hợp lệ cần người dùng chọn lại.
- Người kể chọn trước chỉ áp dụng lời kể độc lập. POV ngôi thứ nhất ưu tiên giọng nhân vật. Giữ lựa chọn đã khóa khi bổ sung. Cảm xúc cũ chỉ dùng khi revision văn bản còn khớp. Không tự thêm tiếng cười, nhạc hoặc hiệu ứng làm đổi nội dung.

## Dữ liệu bền vững đề xuất

| Kho | Dữ liệu và ràng buộc |
|---|---|
| Windows Credential Manager | Mục tiêu duy nhất theo không gian dev/release, kết nối, định danh khóa và origin. Mỗi khóa một mục. Không tự dùng khóa LLM cho TTS. |
| `tts.sqlite3` | Kết nối và origin, tham chiếu khóa theo thứ tự, chế độ thủ công/tự động, phạm vi hạn mức, khả năng model, danh mục giọng và quyền theo khóa, giọng đã lưu, metadata cục bộ, lịch sử lựa chọn. Không lưu bí mật. |
| `queue.sqlite3` | Giữ bảng 42 và thêm phiên bản schema, bản chụp cấu hình tác vụ không có key, kế hoạch phần, lần gửi, quyền gửi lại một lần, ID tác vụ từ xa, mã định danh yêu cầu, trạng thái, hash tệp, thời lượng và chỉ mục phần. Khóa duy nhất theo công việc, revision, chương, phần và số lần gửi. |
| Cache hiện tại | Chương FLAC và clip được bảo vệ bằng tham chiếu. Đường dẫn ứng dụng quản lý, ghi và giải mã giới hạn, không theo liên kết. Tệp đang làm không bị dọn bởi tác vụ khác. |

Đặt thông tin có thể thay đổi, như thời điểm làm mới hoặc khóa đang dùng, ngoài khóa nội dung. Dấu nhận diện âm thanh bao gồm phiên bản chuẩn hóa, văn bản thực đọc, ngôn ngữ, nhà cung cấp, miền nhận diện giọng, kết nối, model, Voice ID và revision, chỉ dẫn/cảm xúc thực gửi, tham số làm đổi âm thanh. Không gồm API key, tên hiển thị của giọng, tiêu đề sách, thư mục, tốc độ hậu kỳ, bitrate hoặc bìa. Khóa chương thêm thứ tự, khoảng nghỉ và quy tắc ghép. Dùng lại phần riêng lẻ khi còn clip hoặc có khoảng mẫu đã xác minh để trích từ chương. Nếu thiếu, chỉ rõ chương phải tổng hợp lại trước khi chuyển từ xuất lại sang hành động tạo Audio.

## Gửi, dừng và phục hồi

| Tình huống | Hành động bắt buộc |
|---|---|
| Chuẩn bị | Kiểm cache trước. Ghi bền vững lần gửi và generation trước khi cho phép I/O. Một phần chỉ có một chủ sở hữu. Không giữ giao dịch SQLite trong thời gian chờ mạng. |
| Chưa gửi chắc chắn | Tối đa ba lần kết nối lại. Không suy luận chưa gửi chỉ vì không nhận được HTTP response. |
| Từ chối do tốc độ | Chờ Retry-After hoặc lùi có giới hạn khi biết chắc bị từ chối, giảm song song theo phạm vi chung. Không chuyển key. |
| Hết hạn mức đã xác nhận | Nếu tự động, thử khóa tiếp theo theo thứ tự, cùng kết nối và đủ quyền, không quay vòng. Không còn khóa phù hợp thì báo hết hạn mức. Thủ công luôn dừng. |
| Sai khóa, thiếu quyền, mất model/giọng | Hiển thị hành động sửa kết nối, chọn lại model hoặc giọng. Không tự đổi sang nguồn khác. |
| Có Task ID từ xa | Lưu ID trước khi chờ. Khôi phục bằng đọc trạng thái hoặc tải đúng kết quả đã biết. Không tạo tác vụ mới chỉ vì mất phản hồi khi tải. |
| Mất kết nối sau gửi, 5xx chưa rõ, crash trong lúc gửi | Chuyển Cần xử lý. Để sau không phát sinh I/O tạo mới. Gửi lại phải khớp attempt, phần, revision và generation, tiêu thụ quyền đúng một lần. Không suy diễn thành công, không tự đổi key. |
| Audio bất thường | Đối chiếu MIME và chữ ký thực, kiểm JSON lỗi kể cả HTTP 200, giới hạn byte và thời lượng, giải mã trọn vẹn và kiểm tín hiệu kết thúc. Cách ly kết quả nghi thiếu hoặc im lặng. Không tự tính là xong hoặc tổng hợp lại. |
| Tạm dừng, thoát, hủy | Ngừng cấp việc mới, lưu các phần đã được xác minh. Tách yêu cầu đã gửi khỏi phần chưa gửi. Hủy tại máy không bảo đảm máy chủ dừng xử lý. Không tự phát lại khi khởi động. |

Giới hạn lưu sẵn theo gói và model, ưu tiên dữ liệu thực tế đáng tin cậy. Nếu không biết hạn mức, bắt đầu thận trọng. Tổng hợp và polling có ngân sách tốc độ riêng. Dùng bộ điều phối chung theo tài khoản hoặc project, kể cả khi có nhiều key hoặc nhiều sách. Khi chọn việc kế tiếp, bỏ qua sách bị chặn để nguồn độc lập tiếp tục. Tham khảo [ElevenLabs](https://elevenlabs.io/docs/overview/models#concurrency-and-priority), [MiniMax](https://platform.minimax.io/docs/guides/rate-limits#speech) và [Gemini](https://ai.google.dev/gemini-api/docs/rate-limits).

## Biên an toàn và phân phối

- API chính thức chỉ dùng endpoint HTTPS đã biết. Máy chủ riêng đề xuất cho HTTP trên loopback và HTTPS ngoài máy. Chặn URL có userinfo, khóa trong query và chuyển hướng mang credential. Khi tải mẫu hoặc tệp từ CDN không chuyển tiếp header khóa sang origin khác. Kiểm host, kích thước, timeout, MIME và ngăn FFmpeg tự truy cập mạng từ playlist.
- Kiểm tra kết nối qua thao tác không tổng hợp và không gửi sách. Nếu dịch vụ không có endpoint kiểm quyền vô hại, báo chưa xác minh quyền tổng hợp. Không đánh dấu key đúng dựa trên cấu trúc chuỗi. Nhập một khóa/lần, xóa ô sau lưu. Thay origin yêu cầu liên kết lại, không mang khóa cũ sang máy chủ mới.
- Khi gỡ kết nối, dừng cấp yêu cầu mới, xử lý tác vụ đang bay, lưu dấu xóa trước khi xóa bí mật, thử dọn lại nếu gián đoạn. Giữ tham chiếu dự án và cache. Không xóa trên máy chủ. Không cho MCP dùng quyền TTS cục bộ để phát sinh API tính phí.
- Nhật ký chỉ cho phép phiên bản app, mã nhà cung cấp, model đã kiểm, HTTP status, mã lỗi chuẩn, số chương, số lần gửi. Không ghi response thô, URL đã ký, query, header, nội dung, mẫu âm thanh, Voice ID riêng, tên sách và đường dẫn. Không gửi dữ liệu từ Figma đến dịch vụ.
- FFmpeg và FFprobe đóng gói ở thư mục ứng dụng. Phân giải theo đường dẫn tuyệt đối đã xác minh cho Setup và portable, không tìm trong thư mục sách. Ghim build Windows x64, SHA-256 độc lập, giấy phép, thông báo, nguồn tương ứng và codec cần thiết gồm libvorbis cho OGG/WebM. Kiểm [điều kiện phân phối FFmpeg](https://ffmpeg.org/legal.html) trước khi phân phối. Không tự bật ký số hay phát hành công khai.
