# Noveloud 40 · Kế hoạch triển khai và nghiệm thu

[Phạm vi Q1–Q51](01-san-pham.md) · [Thiết kế kỹ thuật](02-kien-truc.md) · [Thử prototype](README.md)

**Bản thiết kế 02 đã duyệt.** Bản thử nội bộ Windows `0.1.0.40` đã có [kết quả kiểm tra theo nhóm](../../native/ACCEPTANCE.md). Mỗi ô chỉ được đánh dấu khi có bằng chứng cho toàn bộ nội dung của dòng. Các dòng còn mở có thể đã qua một phần kiểm thử tự động.

- [x] Chạy hồi quy điều hướng, trình đơn chuột phải và Shift+F10, xác nhận tên dự án và thao tác hủy xóa.
- [x] Kiểm tra EPUB hai chương qua OmniVoice CPU, dùng FFprobe kiểm M4B và hai MP3 đánh số.
- [x] Kiểm tra lưu hàng đợi qua khởi động lại và ngăn tự gửi lại yêu cầu AI chưa rõ kết quả.
- [x] Kiểm tra dịch trực tiếp bằng máy chủ giả, thuật ngữ khóa, chương 128, chỉnh sửa thủ công, lỗi xuất tệp và tiếp tục từ chương chưa xong.
- [x] Kiểm tra phân vai ngôi thứ nhất, bổ sung một giọng, giữ giọng đã khóa và ẩn tên hồ sơ trong yêu cầu giả.
- [x] Đóng gói nội bộ, đối chiếu manifest, phiên bản Windows, SHA-256, kiểm tra mã cài đặt với dữ liệu giả và kiểm bộ cập nhật portable.

## 1. Điều hướng và thư viện · Q1, Q4–Q6, Q8, Q19, Q31–Q32, Q46

- [ ] Chuyển điều hướng Slint và xử lý lệnh Rust sang năm mục. Mở mới và từ thư viện cũ đều vào Tạo Audio. Bỏ lối đọc độc lập, nghe tiếp, mini-player, Studio, Thêm tập và dấu ba chấm, kể cả phím tắt. Vẫn mở, biên tập và xuất được sách nhiều tập đã có.
- [ ] Kiểm hover, click, Enter, Tab, Escape, focus sau khi đóng menu. Nhấp phải vào sách khác sách đang chọn và Shift+F10 phải tác động đúng sách. Biểu tượng thư mục và tải lại có tooltip, tên trợ năng, trạng thái bận và giảm chuyển động.
- [ ] Nhập tệp trùng tên khác nội dung, cùng nội dung khác tên, chọn mới, tiếp tục và hủy. Chỉ lưu khi bắt đầu. Thử sửa tiêu đề và tác giả, khởi động lại để kiểm tra.
- [ ] Xóa thử dự án tổng hợp có bản dịch chưa xuất, dự án bận, cache chung, thư mục lạ, liên kết và thư viện chỉ đọc. Hủy giữ nguyên. Ngắt ở từng mốc rồi tải lại. So SHA-256 nguồn, tệp xuất, giọng và dự án khác trước sau.

**Bằng chứng** gồm ảnh cửa sổ hẹp và rộng, đường đi bàn phím, kết quả quét thư viện và đối chiếu tệp.

## 2. Cài đặt tập trung · Q8–Q9, Q11, Q21, Q26–Q30, Q34, Q40, Q48

- [ ] Bảy mục Cài đặt có thể đến trực tiếp. Thử mặc định theo ngôn ngữ, ghi đè riêng từng sách, đổi ngôn ngữ giao diện không đổi ngôn ngữ TTS. Chuyển giữa các trang không làm mất bản nháp.
- [ ] Setup mới cài không chọn model. Thử nâng cấp và bảo trì bằng dữ liệu giả. Model đã có không tải lại. Từ sách thiếu model, tải, hủy, thử lại, kiểm dung lượng, thiết bị và quay lại đúng sách. Mô phỏng thiếu VRAM và CPU dự phòng.
- [ ] Hồ sơ năm nhóm, nhiều mẫu cảm xúc vẫn là một giọng. Thử nghe văn bản dán, thêm, thay, mẫu hỏng, mẫu thiếu và giọng tích hợp. Kiểm cấu trúc tương thích hồ sơ cũ bằng bản sao dev.
- [ ] API dùng máy chủ giả. Kiểm nhiều kết nối, chia model, đổi đích, khóa sai và xóa cấu hình. Không log khóa. Toast quay về đúng phạm vi, ngôn ngữ và sách. Lưu cấu hình không gửi sách. Kiểm token đã biết, chưa biết và tổng lô. Không còn tiền hoặc hộp xác nhận gửi thông thường.

**Bằng chứng** gồm nhật ký yêu cầu đã che dữ liệu, số request, ảnh toast và kết quả kiểm đường dẫn cài model.

## 3. EPUB thành Audio một giọng · Q2–Q3, Q9, Q12–Q13, Q31, Q41, Q47, Q51

- [ ] Với máy có model, thả một EPUB và bấm Tạo Audio đúng một lần. Tạo được M4B ngay cả khi chặn mạng. Kiểm cả kéo thả thật từ Explorer, trình chọn, định dạng khác, tệp hỏng và trùng tên.
- [ ] Kiểm chương, ngoại truyện, lời tựa, mục lục, trang bản quyền, chú thích và tùy chọn đọc phần giới thiệu. Thử nghe, đổi giọng và sửa một đoạn trước khi xuất.
- [ ] Dùng FFprobe và nghe mẫu kiểm thời lượng, mục lục, ảnh bìa có sẵn, tác giả, mã hóa, thứ tự MP3 theo chương, MP3 nguyên cuốn và tên chứa ký tự cấm. Thử trên trình nghe di động khi có thiết bị. Không tự ghi đè.
- [ ] Hỏng một chương, tạo lại và kiểm số lần gọi worker. Dọn WAV chỉ sau khi xác minh đầu ra. Mô phỏng thời gian, ngưỡng 30 ngày và 30 GB, ổ đầy, cache mất, việc chưa hoàn thành và file bị khóa.

**Điều kiện qua** là mở và nghe được file thật, không có HTTP từ luồng một giọng cục bộ và không mất nguồn khi có lỗi.

## 4. Tác vụ và phục hồi · Q14–Q15, Q20, Q23, Q39, Q42, Q44, Q46–Q48

- [ ] Kéo nhiều sách hoặc thư mục có tệp hỏng, áp dụng chung, đổi thứ tự, chuyển trang, tạm dừng, tiếp tục, hủy từng cuốn. Đối chiếu huy hiệu và số việc thật. Một sách chờ không chặn sách khác độc lập.
- [ ] Kiểm tranh chấp giữa hai cửa sổ, bấm đôi, tạm dừng lúc ghi WAV, dừng tiến trình trước và sau khi công bố đầu ra. Mở lại có Tiếp tục, Để sau, Hủy. Không nhân đôi tệp hoặc yêu cầu đã gửi.
- [ ] Thử đóng khi rảnh và đang bận, ghi nhớ hành vi, khôi phục từ khay, thông báo bị tắt và tạo khay thất bại. Không tự nâng quyền MCP.

**Bằng chứng** gồm lịch chuyển trạng thái, số bước đã dùng lại, hash đầu ra, số request giả và mốc phục hồi.

## 5. Dịch và xuất EPUB · Q7, Q16–Q18, Q28–Q30, Q36–Q40, Q44–Q45, Q48, Q50–Q51

- [ ] Kiểm bằng endpoint giả rằng bước đầu là dịch, không có prescan hoặc phân vai nguồn. Đối chiếu ID để chứng minh toàn bộ phần văn bản đã chọn kể cả text rác được gửi, ảnh nhị phân không được gửi. Bắt lỗi thiếu, lặp, sai thứ tự, tự tóm tắt, ID không tồn tại, gộp sai, xóa cả chương.
- [ ] Chạy ví dụ chương 128 trong tài liệu sản phẩm. So ảnh, chú thích, liên kết, lời thoại, tiêu đề, chữ nghiêng, dấu câu, xưng hô, khóa thuật ngữ, tóm tắt và thứ tự qua ít nhất ba chương. Thử tái sử dụng bảng thuật ngữ trên cuốn khác.
- [ ] Thử sách EPUB 2 và 3, cấu trúc khó, fallback có cảnh báo. Kiểm EPUBCheck khi có, giải nén đối chiếu tài nguyên và mở lại trên trình đọc độc lập. Thử lưu sửa tay, đóng mở lại và tạo Audio từ chính bản sửa. EPUB đã xuất vẫn giữ khi TTS lỗi.
- [ ] Mô phỏng khóa sai, hết hạn mức, 429, đứt mạng trước và sau gửi, JSON sai, phản hồi thiếu usage. Kiểm không gửi trùng, không tự đổi nhà cung cấp và không tự tiếp tục yêu cầu chưa rõ.

## 6. Nhiều giọng · Q10–Q11, Q18, Q21–Q25, Q33–Q35, Q38, Q41

- [ ] Kiểm đổi POV, bí danh, ngôi thứ nhất kiêm nhân vật, người kể độc lập, hội thoại trực tiếp và mẫu cảm xúc thiếu. Không đếm người kể trùng hai lần.
- [ ] Chặn và so cấu trúc request giả. Chỉ có metadata giọng đúng ngôn ngữ, không có WAV, tên hồ sơ hoặc đường dẫn. Kiểm ba độ phù hợp, ID giả, trùng giọng vai chính và tính nhất quán xuyên chương.
- [ ] Thử cả ba chính sách thiếu giọng. Hiện đúng số thiếu theo nhóm, bổ sung chỉ chọn lại vai thiếu. Kiểm sửa tay sau AI, nghe thử, khóa vai, phân vai lại và tính lại chương chịu ảnh hưởng.
- [ ] Chạy dịch rồi nhiều giọng liên tục. Đối chiếu hash đầu vào phân tích với bản dịch cuối, kể cả sửa tay. Kiểm không phát sinh bước xác nhận thông thường hay gửi lại khi khởi động lại.

## 7. Tích hợp, nâng cấp và bàn giao · Q27, Q32, Q43, Q49 và toàn bộ hồi quy

- [ ] Chạy Rustfmt, Clippy, kiểm Slint, Rust workspace, kiểm từng tệp Python đã sửa bằng Ruff hoặc Pyright, worker và FFmpeg trong dev. Ghi rõ test bỏ qua và thiết bị chưa có.
- [ ] Đối chiếu Figma với ảnh ứng dụng ở 640×420, 920×720 và 1360×790, DPI 100–200%, ngôn ngữ dài và đủ 14 locale. Kiểm bàn phím, Narrator, IME, hover, cuộn và thu phóng. Kiểm chứng với người mới, ghi riêng kết quả thủ công.
- [ ] Thử nâng từ 39 bằng bản sao độc lập, kiểm backup và khôi phục, sách cũ, bản dịch, profile, giọng, model, lỗi mất điện mô phỏng, SQLite đầy. Không dùng dữ liệu thật cho fixture.
- [ ] Đóng gói nội bộ từ cây sạch ngoài cấu hình dev, phiên bản Windows chưa phát hành, kiểm manifest, SHA-256, không dữ liệu riêng. Kiểm cài mới, nâng cấp, hủy, thử lại, bảo trì, gỡ giữ dữ liệu trên Windows sạch. Không tự phát hành, ký hay cài vào máy đang dùng.

Mỗi lần nghiệm thu ghi commit hoặc hash nguồn, môi trường, dữ liệu thử, cách tái hiện, kết quả, log đã khử thông tin nhạy cảm và phần còn thiếu. Nếu không đạt, giữ bản trước, không công bố phiên bản mới.
