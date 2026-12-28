# Noveloud 43 · Giọng đọc qua API

**Đã có bản thử nội bộ 0.1.0-alpha.43 trên Windows x64.** Phạm vi Q1–Q80 đã chốt. Giao diện lấy mốc Figma 01 và hai chỉnh sửa tiếp theo tại V12, V13. Theo dõi [kết quả kiểm thử và giới hạn hiện tại](../../native/ACCEPTANCE.md). Các kiểm thử giao thức dùng máy chủ giả. Chưa dùng tài khoản trả phí.

[Mở prototype từ mục lục](https://www.figma.com/proto/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4295&starting-point-node-id=128%3A4295&scaling=contain) · [Mở trang Figma 43](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4293) · [Xem luồng duyệt](04-giao-dien.md)

Mục tiêu là cho người nghe thả EPUB và tạo sách nói bằng giọng trên máy hoặc dịch vụ đã kết nối. Sau lần thiết lập đầu tiên, nguồn được nhớ và hiển thị trước khi chạy. Người nghe có thể dùng một giọng, để AI phân vai, hoặc tạo Audio từ bản dịch cuối đã lưu.

| Tài liệu | Nội dung |
|---|---|
| [01 · Phạm vi sản phẩm](01-san-pham.md) | 80 quyết định cuối, các đề xuất đã bỏ và điều kiện từng hành trình |
| [02 · Kiến trúc Rust và SQLite](02-kien-truc.md) | Tích hợp bản 42, giao thức, quyền giọng, gửi lại, cache, bảo mật và công cụ âm thanh |
| [03 · Kế hoạch triển khai](03-ke-hoach.md) | 8 chặng và 22 nhóm kiểm thử với điều kiện nghiệm thu |
| [04 · Giao diện](04-giao-dien.md) | 96 khung Figma, 7 điểm bắt đầu, 30 chuỗi điều hướng và tiêu chí tương tác |

## Các ràng buộc xuyên suốt

- Bốn dịch vụ chính thức gồm ElevenLabs, MiniMax, OpenAI và Google Gemini TTS. Máy chủ tự triển khai có thể dùng giao thức tương thích OpenAI. Mỗi cuốn dùng một nguồn, mỗi yêu cầu dùng một giọng.
- Người dùng thêm từng khóa. Đồng bộ danh mục không tự lưu giọng vào thư viện. Khi hết hạn mức, chế độ tự động chỉ chuyển sang khóa có đủ quyền. Kết quả chưa rõ luôn phải dừng và hỏi trước khi gửi lại.
- API một giọng chạy bằng Rust và công cụ âm thanh đóng gói sẵn. Không bắt cài Python, CUDA, GPU hoặc model cục bộ. Dịch và phân vai dùng kết nối LLM độc lập.
- Các phần giữ nguyên dựa trên [thiết kế 40](../noveloud-40/README.md), [thay đổi Native 41–42](../../native/README.md) và [nghiệm thu Native](../../native/ACCEPTANCE.md). Khi có khác biệt về TTS, áp dụng quyết định mới nhất trong hồ sơ này.

Mốc Figma bản duyệt 01 là `2434098931803157434`. Phạm vi đã chốt tách biệt với phê duyệt giao diện và nghiệm thu ứng dụng.
