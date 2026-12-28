# Noveloud 43 · Bản duyệt giao diện 01

[Mở bản mẫu](https://www.figma.com/proto/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4295&starting-point-node-id=128%3A4295&scaling=contain) · [Trang thiết kế](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4293) · [Phạm vi](01-san-pham.md)

Trang `128:4293`, mốc Figma `2434098931803157434`. Nhấn **Home** trong prototype để trở về mục lục H1. Phím này trong ứng dụng thật vẫn dùng cho điều hướng danh sách và văn bản. Màn hình 43 kế thừa bản duyệt 02 của 40 và các sửa đổi 41–42. Giữ Nunito, màu tím mực, bìa hải đăng, năm mục chính, hành động cuối cửa sổ và thư viện giọng trong Cài đặt → Audio.

## Chỉnh sửa sau mốc 01

- V12 (`128:4325`) nhóm các trường thông tin hồ sơ giọng cục bộ, tách các lựa chọn yêu thích và cho phép AI phân vai.
- V13 (`128:4326`) đặt tệp CSV/JSON cạnh kết quả nhập ở cửa sổ rộng. Tên máy chủ nằm trên tiêu đề. Cảnh báo nằm dưới kết quả. Khi cửa sổ hẹp, hai vùng xếp dọc.

## Nên duyệt theo thứ tự nào?

1. Mở **Kết nối lần đầu**, chọn ElevenLabs và bấm Kết nối. Nghe mẫu có sẵn, chọn hai giọng, thêm vào thư viện rồi tạo Audio. Lần sau bắt đầu từ A1.
2. Ở A2, chuyển sang **Nhiều giọng**, mở danh sách người kể, chọn Trung Kiên rồi bổ sung giọng cho Ông Hải. Xem cách giữ các vai đã có và nguồn dùng cho cuốn sách.
3. Ở B1, bật **Tạo Audio** để thấy lựa chọn nguồn và giọng theo tiếng Việt đích. So với chỉ xuất EPUB ở X10.
4. Mở **Tác vụ**, chọn Xem yêu cầu ở sách đầu tiên. So sánh Để sau với Gửi lại. Xem riêng hết hạn mức, mất quyền, âm thanh bất thường và xuất lại từ cache.

## Phạm vi từng nhóm

| Khung | Số lượng | Mục đích |
|---|---:|---|
| [H1](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4294) | 1 | Mục lục dành riêng cho duyệt mẫu |
| [K1–K16](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4296) | 16 | Kết nối chính thức, tự triển khai, quản lý từng khóa, xóa và liên kết lại |
| [V1–V15](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4313) | 15 | Giọng của tôi, Khám phá, chọn nhiều, hồ sơ, nghe thử và ngoại tuyến |
| [A1–A16](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4329) | 16 | EPUB, một giọng, phân vai, nguồn, người kể, nâng cao và lô nhiều sách |
| [B1–B5](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4346) | 5 | Dịch rồi xuất EPUB hoặc tạo Audio |
| [D1–D19](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4352) | 19 | Tiến độ, lỗi, thay giọng, phục hồi, hủy và thành phẩm |
| [S1–S4](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4372) | 4 | Cửa sổ hẹp 640 × 520 |
| [X1–X12](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=135-3630) | 12 | Bổ sung vai, mẫu đã tạo, lọc, model, LLM, dự án và kết quả |
| [Y1–Y8](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=137-3803) | 8 | Mẫu theo dịch vụ, khóa thủ công hoặc tự động, danh mục riêng, đổi model |

## Tương tác cần giữ khi lập trình

- Không đẩy người dùng sang cài model khi đang chọn nguồn API. Cài đặt và thư viện mở từ sách cần quay lại đúng sách và vị trí đang sửa. Chỉ cập nhật khi người dùng lưu. Bỏ qua Khám phá vẫn giữ kết nối.
- Giọng đã lưu và danh mục dịch vụ có bộ lọc riêng. Hiện nguồn của từng hồ sơ. Danh sách dài có thanh cuộn và hỗ trợ Home, End, Page Up, Page Down. Giữ lựa chọn theo ID sau đồng bộ. Dùng Enter để chọn mục, Esc đóng rồi trả focus.
- Cửa sổ rộng có bìa và thông tin bên trái, cấu hình bên phải. Cửa sổ hẹp xếp dọc, cho cuộn thân, ưu tiên hành động chính. Giữ focus 2 px có khoảng cách, nhãn đọc được, trạng thái có chữ và thông báo tiến độ phù hợp trình đọc màn hình.
- Khi chưa rõ kết quả, hiện sách, chương, dịch vụ và rủi ro gửi lại. Đặt focus ban đầu ở Để sau. Chỉ gửi lại khi kích hoạt đúng nút. Không cho thao tác vào màn phía sau hộp thoại. Khi trở lại hàng đợi giữ vị trí sách. Nút Tiếp tục thông thường không có quyền gửi lại.

## Đối chiếu liên kết

Đã đọc lại 96 khung từ Figma với 7 điểm bắt đầu, 1.397 instance và 2.674 lớp chữ gắn kiểu. Kiểm tra tự động ghi nhận 1.371 hành động điều hướng tới khung đích, gồm cả phím tắt. Không phát hiện khung trống, đích thiếu, khung ngoài đường đi từ H1 hoặc lớp vượt giới hạn cha theo phép đo hình học đã dùng. Đã xem ảnh tổng hợp của cả 96 khung.

Bảng sau kiểm tra sự tồn tại của các cạnh liên tiếp trong dữ liệu prototype. Đây là bản minh họa theo tình huống. Một số thao tác dùng chung màn mẫu và không lưu lựa chọn xuyên suốt. Dữ liệu sách, giọng và khóa đều minh họa. Giao diện chưa kết nối dịch vụ, phát âm thanh, ghi tệp hay chạy Slint.

| Tình huống | Chuỗi khung đã kiểm tra |
|---|---|
| [Kết nối đầu tiên, lưu hai giọng và tạo M4B](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4295) | H1 → K15 → K2 → K5 → V2 → V3 → V5 → A2 → D1 → D12 |
| [Dùng lần sau và xuất thêm MP3](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4295) | H1 → A1 → A2 → D1 → D12 → D13 → X4 |
| [Thêm giọng trên máy chủ riêng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4298) | K2 → K3 → K4 → K13 → K14 → V1 |
| [Nhập tệp giọng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4309) | K13 → V13 → V1 |
| [Đường dẫn danh mục máy chủ](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4309) | K13 → Y6 → K13 |
| [Thêm khóa và chọn thủ công](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4297) | K1 → K7 → K8 → K7 → Y5 → Y4 → K7 |
| [Xóa kết nối và liên kết lại](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4297) | K1 → K7 → K10 → K11 → K12 → K1 |
| [Kết nối MiniMax](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4299) | K3 → Y1 → Y7 → V1 |
| [Chọn OpenAI](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4299) | K3 → Y2 → K16 |
| [Chọn Gemini](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4299) | K3 → Y3 → K16 |
| [Chọn nguồn cục bộ](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4331) | A2 → A3 → A14 |
| [Đổi nguồn và tìm giọng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4331) | A2 → A3 → A11 → A15 → Y7 |
| [Chọn giọng khác](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4331) | A2 → A4 → X3 → D1 |
| [Chọn người kể và bổ sung vai](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4336) | A7 → A8 → X2 → A9 → X1 → A10 → D1 |
| [Tạo mẫu từ văn bản](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4314) | V1 → V6 → V8 → X5 → V6 |
| [Sửa hồ sơ](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4314) | V1 → V6 → V7 → V6 |
| [Lô có sách thiếu giọng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4330) | A1 → A12 → D17 → V2 |
| [Chỉ dịch và xuất EPUB](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4347) | B1 → X10 |
| [Dịch rồi nhiều giọng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4347) | B1 → B2 → B3 → B4 → D2 |
| [Dịch rồi một giọng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4348) | B2 → B4 → D2 |
| [Để sau rồi xác nhận gửi lại](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4354) | D2 → D4 → D2 → D4 → D1 |
| [Thay giọng mất quyền](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4354) | D2 → D5 → D6 → D1 |
| [Hết hạn mức](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4354) | D2 → D3 → K8 |
| [Tạm dừng rồi tiếp tục](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4353) | D1 → D10 → D1 |
| [Hủy tác vụ](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4353) | D1 → D11 → D19 |
| [Sao chép lỗi](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4359) | D7 → D8 → D9 → D7 |
| [Đổi model cho sách](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4335) | A6 → X7 → Y8 → A6 |
| [Cửa sổ hẹp](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4373) | S1 → S2 → S1 |
| [Để sau khi chưa rõ kết quả](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4375) | S3 → D2 |
| [Tiếp tục việc đã dừng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk/Noveloud?node-id=128-4354) | D2 → D18 → D1 |
