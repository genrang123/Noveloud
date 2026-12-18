# Noveloud 43 · Kế hoạch triển khai và nghiệm thu

[Phạm vi](01-san-pham.md) · [Kiến trúc](02-kien-truc.md) · [Giao diện](04-giao-dien.md)

Đây là kế hoạch sau khi duyệt thiết kế. Các kiểm thử Native dưới đây chưa chạy cho bản 43. Mỗi chặng kết thúc bằng bằng chứng chạy được trên môi trường phát triển. Mọi dịch vụ tính phí dùng máy chủ giả và văn bản tổng hợp trong quá trình phát triển.

## Thứ tự thực hiện

| Chặng | Công việc | Điều kiện chuyển chặng |
|---|---|---|
| 1. Chuẩn bị | Đối chiếu Native 42 và bản dev, giữ riêng cấu hình dev. Rà tài liệu model, khả năng phân phối FFmpeg và FFprobe. Chuẩn bị máy chủ giả HTTP, WebSocket và tác vụ từ xa. | Có dữ liệu giả đúng giao thức từng dịch vụ, bộ đếm lần gửi và ma trận codec. Chưa phụ thuộc tài khoản thật. |
| 2. Kết nối | Tách Local và API trong Rust, thêm kho kết nối, thao tác khóa và giao dịch nâng cấp. Làm nhóm K, Y, giữ LLM 42. | Thêm từng khóa, sửa, gỡ, liên kết lại, hủy lúc đang kiểm tra. Số yêu cầu tổng hợp bằng 0. |
| 3. Giọng | Đồng bộ nền, phân trang và gộp quyền. Giọng của tôi, Khám phá, chi tiết, mẫu có sẵn, nhập ID và danh sách. | Vượt kiểm thử danh sách lớn, quyền theo khóa, tính tương thích và ngoại tuyến. Không mất chỉnh sửa sau đồng bộ. |
| 4. Sổ lần gửi | Thêm kế hoạch từng phần, checkpoint, điều phối theo phạm vi hạn mức và xác nhận gửi lại dùng một lần. Tích hợp với Queue trước khi bật bất kỳ lệnh tổng hợp nào, kể cả tạo mẫu. | Tiêm lỗi ở từng ranh giới ghi đĩa và mạng. Chứng minh không gửi trùng khi tự phục hồi. |
| 5. Tổng hợp | Chạy xuyên suốt một giọng bằng máy chủ giả tương thích OpenAI đến M4B. Sau đó thêm ElevenLabs, MiniMax, Gemini và OpenAI Realtime theo hợp đồng riêng. Dùng cùng đường kiểm âm thanh cho mẫu chủ động và chương. | Cả năm nguồn có bài test riêng, phát hiện stream thiếu, đúng thứ tự và định dạng. Không khởi chạy worker hoặc yêu cầu CUDA cho API. |
| 6. Tích hợp Studio | Nguồn, giọng, nâng cao, chọn người kể, thiếu vai, dịch rồi đọc, lô nhiều sách, điều khiển tác vụ, sửa kết nối và xuất lại. | Hoàn thành luồng A, B, D, S, X. Giữ lựa chọn khi mở thư viện rồi quay lại. Phục hồi đúng sách, đúng phần. |
| 7. Hồi quy | Kiểm giao diện, bàn phím, 14 locale, đóng khay, MCP, dữ liệu cũ, xóa dự án, cache dùng chung và CPU cục bộ. | Không hồi sinh tác vụ đã xóa, không mất dữ liệu, không làm hỏng hành vi 41–42. Báo riêng bài bỏ qua. |
| 8. Phân phối | Tăng phiên bản đồng bộ, cập nhật danh mục giấy phép, đóng gói bản ứng dụng, Setup và portable có FFmpeg/FFprobe. Kiểm cập nhật trên bản sao độc lập. | Chạy trên máy Windows x64 không có FFmpeg trong PATH, không Python, CUDA, model hoặc giọng cục bộ. Kiểm đầu ra, hash và gỡ cài đặt giữ dữ liệu. |

## Các bài kiểm thử bắt buộc

| ID | Dữ liệu và lỗi giả lập | Kết quả phải quan sát |
|---|---|---|
| T01 | Cấu hình và tác vụ Local của 42, có cả công việc dừng giữa chừng | Đọc đúng nguồn cũ. Không phát sinh truy cập TTS bên ngoài. Nâng cấp lỗi thì dữ liệu 42 vẫn phục hồi được. |
| T02 | Mỗi nhà cung cấp, cùng endpoint với hai key, máy chủ không khóa, thiếu endpoint liệt kê | Cho thêm từng key, không tạo âm thanh. Phân biệt chưa xác minh, sai khóa và không có danh mục. Gỡ TTS không làm mất khóa LLM. |
| T03 | Đổi origin, chuyển hướng khác miền, response chứa khóa giả và đường dẫn, clipboard chẩn đoán | Không chuyển bí mật sang miền mới. Quét SQLite, tệp phụ, snapshot, log, crash report và nội dung sao chép không thấy dữ liệu nhạy cảm. |
| T04 | 1.000 giọng qua nhiều trang, ID trùng, cùng tên khác ID, vòng lặp token, lỗi ở trang cuối | Không mất danh mục cũ hoặc sửa tay. Không nhân đôi giọng khi đồng bộ. Truy cập giọng đầu, thứ 33 và cuối cùng bằng cuộn và bàn phím. |
| T05 | Đồng hồ giả 23 giờ 59 phút rồi đủ 24 giờ, hai màn cùng yêu cầu, ngoại tuyến | Một lần làm mới nền khi đến hạn và đang dùng. Không chặn UI. Giữ bản cũ khi lỗi. Đồng bộ tay vẫn hoạt động. |
| T06 | Mẫu có sẵn, cache hit, không có mẫu, thử văn bản riêng và mất mạng | Không tổng hợp khi chỉ duyệt. Bấm Tạo mẫu gửi đúng văn bản một lần. Nếu chưa rõ kết quả, bắt buộc xử lý như T12. |
| T07 | EPUB vi-VN, en, ja và bản dịch sang vi. Thay đổi locale UI trong khi chọn | Lọc theo văn bản đọc. Không mang giọng của sách trước sang ngôn ngữ khác. Tác vụ đã xếp giữ nguyên lựa chọn. |
| T08 | Hai khóa mỗi khóa chỉ có một nửa số vai. Khóa thứ ba có mọi giọng nhưng sai model | Không gửi phần nào khi không có khóa hợp lệ cho cả sách. Không phân vai lại hoặc tự đổi nhà cung cấp. |
| T09 | Ngôi thứ nhất, vai chính khóa, vai phụ thiếu, người kể chọn trước, đổi một giọng | Đúng POV, giữ khóa, bổ sung có lọc, gác sách hoặc tái dùng theo lựa chọn. Payload LLM không có tên hồ sơ riêng, Voice ID thật, WAV, đường dẫn hoặc key TTS. |
| T10 | Unicode tổ hợp, thoại xen lời kể, cùng vai đổi cảm xúc, câu dài, một từ vượt giới hạn | Mỗi yêu cầu một giọng. Đo đúng đơn vị, bảo toàn thứ tự và dấu. Không gửi đoạn lân cận. Không gọi LLM mới cho một giọng. |
| T11 | DNS lỗi trước gửi, lỗi xác thực, 429 tốc độ, quota hết, hai key chung project và một project khác | Tối đa ba lần kết nối lại khi chưa gửi. Chờ đúng giới hạn. Chỉ hết quota đã xác định mới đổi khóa hợp lệ theo thứ tự. Chế độ thủ công dừng. Không nhân hạn mức project. |
| T12 | Máy chủ nhận nội dung rồi ngắt. Khởi động lại, bấm Tiếp tục, Để sau, đổi key, bấm đúp Gửi lại | Bộ đếm vẫn là 1 trước xác nhận. Sau một phê duyệt hợp lệ là 2. Phê duyệt cũ không có hiệu lực ở phần, sách, revision hoặc lần thử khác. |
| T13 | Tác vụ async đã nhận ID, mất mạng lúc truy vấn hoặc tải. URL tải hết hạn | Chỉ truy vấn hoặc lấy lại kết quả đã biết. Tổng số lệnh tạo vẫn là 1. Khi không chứng minh được kết quả, chuyển T12. |
| T14 | Dừng ngay trước gửi, trong stream, sau đổi tên tệp, trước commit, SQLite đầy, bị khóa, tệp thiếu hoặc sai hash | Phục hồi trên bằng chứng đã ghi. Không đánh dấu xong khi âm thanh thiếu. Không gửi lại phần chưa rõ. Các phần hợp lệ giữ nguyên. |
| T15 | WAV, PCM, FLAC, MP3, sai tần số, stereo, HTTP 200 trả JSON lỗi, mất frame cuối, byte rỗng, toàn im lặng | Giải mã và chuẩn hóa đúng hoặc cách ly. Không xuất sách cụt. Kiểm kỹ thuật không thêm bước ASR. |
| T16 | Phần về ngược thứ tự, khoảng nghỉ, chênh âm lượng. Xuất M4B và MP3 từng chương ở 1× và 1,1× | Đúng thứ tự, không nhân đôi khoảng nghỉ hoặc tốc độ. Đo thời lượng bằng FFprobe. Đối chiếu mục lục, bìa, tên tệp, clipping và nghe mẫu. |
| T17 | Đổi đầu ra, tốc độ, bìa, tên. Sau đó xóa cache hai chương, sửa một câu, đổi giọng, đổi model, đổi nguồn | Khi đủ cache, không gửi mới. Thiếu cache phải chỉ rõ phần thiếu. Tạo lại đúng phần ảnh hưởng khi có dữ liệu. Đổi model hoặc nhà cung cấp tạo lại cả cuốn, giữ file cũ. |
| T18 | Dịch đã lưu, sửa tay, tắt ứng dụng trước và sau khi tạo tác vụ Audio con, TTS lỗi | Lưu EPUB và bản dịch. Một tác vụ con trên một lần chạy. Không dịch lại hoặc đọc văn bản nguồn khi khôi phục. |
| T19 | Lô nhiều ngôn ngữ, có sách thiếu giọng, hai kết nối và một nguồn trên máy | Sách độc lập chạy tiếp. Pause, hủy, dọn cache và xóa sách tuân thủ khóa 42. Không giải phóng phần của tác vụ còn sống. |
| T20 | Không Python, không GPU, chưa tải model, PATH trống. Thử kích hoạt qua MCP | API một giọng hoàn tất mà không mở cài đặt model. Không cho MCP khởi phát hoặc duyệt gửi lại API tính phí qua lệnh cục bộ. |
| T21 | 640×420, 640×520, 1120×790, 1360×790, DPI khác nhau, chuỗi dài ở 14 locale | Không cắt hành động chính. Focus hiện rõ, trả đúng mục sau modal. Esc và Enter mặc định không gửi lại. Kiểm Narrator và IME trên máy thật khi có điều kiện. |
| T22 | Setup, portable, nâng từ 42 trên bản sao và gỡ. Thiếu hoặc sửa FFprobe, có executable giả trong thư mục sách | Từ chối binary không tin cậy, không chạy từ thư mục sách. Gói không có khóa, sách, giọng cá nhân, model hoặc đường dẫn dev. |

## Bằng chứng trước bàn giao

- Ghi lại phiên bản nguồn, kết quả Rustfmt, Clippy, Slint, các bài Rust, kiểm tra Python nếu có sửa, ảnh trạng thái chính và danh sách skip. Không cộng nhiều lượt chạy chồng lặp.
- Với mock, giữ bảng số lần gửi theo ID tổng hợp giả và bằng chứng trạng thái sau restart. Đối chiếu các đầu ra bằng công cụ trong gói. Chạy kiểm thử cục bộ riêng để tránh nhầm kết quả giữa hai nguồn.
- Đối chiếu model và điều khoản phân phối tại thời điểm đóng gói. Chỉ thử dịch vụ tính phí khi có chỉ đạo và môi trường phù hợp. Báo riêng những gì chưa kiểm bằng tài khoản thật, nhất là độ trung thành khi đọc dài, quyền giọng, quota và chất lượng cảm nhận.
- Giữ bản đang dùng và bộ cài cũ. Không công bố bản phát hành, tự ký hoặc bật cập nhật tự động trong phạm vi này.
