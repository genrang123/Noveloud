# Noveloud 40 · Bản duyệt thiết kế

Trang Figma **Noveloud / 40 · Từ EPUB đến sách nói** nằm cùng tệp với trang 39. Trong chế độ trình chiếu, chọn **00 · Mục lục tương tác**. Bấm tên một hành trình để đi từ đầu hoặc chọn một tình huống ở bên phải. Nhấn `Home` khi cửa sổ trình chiếu có focus để quay lại mục lục. Nếu menu đang mở, nhấn `Esc` trước. Có thể chọn lại luồng 00 từ danh sách luồng của Figma.

## Tài liệu

1. [Yêu cầu sản phẩm và 51 quyết định](01-san-pham.md)
2. [Kiến trúc đề xuất, xử lý nội dung, API, SQLite và khôi phục](02-kien-truc.md)
3. [Bảy giai đoạn và checklist nghiệm thu Native](03-ke-hoach.md)

## Nên thử trước

| Tình huống | Thao tác trong prototype | Điều cần xem |
|---|---|---|
| Một giọng có sẵn | Tạo Audio → Chọn EPUB → Tạo Audio → Mở thư mục | Từ sau khi nhập chỉ cần một nút. Có thể đổi M4B sang MP3 nguyên cuốn hoặc theo chương. |
| Máy chưa có model | Thiếu model → Tải và tiếp tục | Quay đúng bước tạo Audio. Cài mới ở nhóm G không chọn model. |
| Dịch độc lập | Dịch truyện → Chọn EPUB → Bắt đầu dịch → Kiểm tra | So tiêu đề chương trùng, thông báo mất ảnh và ảnh minh họa. Lưu thay đổi trước khi tạo Audio. |
| Thiếu API | Thiếu API → Thiết lập API → Kiểm tra kết nối → Quay lại dịch truyện | Bản nháp còn nguyên. Chỉ bắt đầu khi bấm nút chạy. |
| Dịch rồi làm sách nói | Dịch và tạo Audio → Chế độ đọc → Bắt đầu dịch | Chọn nhiều giọng trước khi chạy. AI phân vai trên bản tiếng Việt. |
| Phân vai chưa đủ | Nhiều giọng → Tạo Audio → Xem phân vai → chọn lại giọng của Mai | So lựa chọn đã giữ với kết quả AI. Có nhánh bổ sung và dùng lại giọng phụ. |
| Phục hồi | Tác vụ → Thêm vào hàng đợi → Xem tác vụ. Thử thêm Khôi phục và API chưa rõ từ mục lục | Tách tiếp tục công việc cục bộ khỏi gửi lại một yêu cầu chưa biết kết quả. |
| Xóa an toàn | Thư viện → hàng sách đầu tiên → Xóa sách → Hủy hoặc Xóa sách | Kiểm cảnh báo bản dịch chưa xuất và phạm vi dữ liệu được giữ. |
| Cấu hình | Rê chuột trên Cài đặt → Audio → Thư viện giọng → Xem hồ sơ | Một giọng có nhiều mẫu cảm xúc. Xem thêm Lưu trữ để kiểm chính sách cache. |

## Bản đồ khung

| Nhóm | Mã | Nội dung |
|---|---|---|
| A | A1–A25 | Nhập, xuất, kiểm tra và làm lại chương, cài model, cửa sổ hẹp |
| B | B1–B30 | Dịch, thuật ngữ, token, biên tập, xuất EPUB và tạo Audio từ bản dịch |
| C | C1–C14 | Phân vai, góc nhìn, thiếu giọng, sửa lựa chọn sau AI |
| D | D1–D22 | Hàng đợi, khôi phục, hạn mức, lỗi API, bộ nhớ, khay hệ thống. D19–D22 là hộp xác nhận trong vùng UI. |
| E | E1–E13 | Thư viện, menu thao tác, xóa, sửa, tìm, quét thư mục và trạng thái bàn phím |
| F | F1–F30 | Cài đặt, gồm lớp menu nổi F29 |
| G | G1–G9 | Cài mới, nâng cấp, bảo trì và gỡ |
| H | H1 | Mục lục bản duyệt |

## Mức kiểm chứng

Bản duyệt 02 trong Figma `2433941148126343927` có 144 khung tính cả mục lục, trạng thái bàn phím, hộp thoại và menu nổi, 9 điểm bắt đầu. Đã kiểm tra khả năng đi đến từng khung từ H1 và 45 chuỗi liên kết qua dữ liệu tương tác Figma, đồng thời xem ảnh render đại diện. Đây là kiểm tra cấu trúc và hình ảnh, chưa phải kiểm thử người dùng hay chạy ứng dụng. Mốc trước chỉnh sửa là `2433922327020537160`.

## Thay đổi sau vòng duyệt 01

- A2, A8 và F2 dùng gạch chân duy nhất trên thanh chính. Liên kết thẳng mép biểu mẫu, phần trăm thẳng mép thanh tiến độ. A8 liệt kê chương đã lưu. Dòng hướng dẫn cách trường ngôn ngữ 6 px.
- B9 căn hai vùng nội dung cùng chiều cao và dùng chữ phụ dưới ô dịch. C4 kết hợp ký hiệu, chữ và màu cho từng mức phù hợp. Hàng thiếu giọng giữ nút nghe thử ở trạng thái tắt.
- D2 đặt Hủy tác vụ ở cột riêng, có xác nhận trước khi dừng. Nút Cài đặt tác vụ dùng kiểu phụ. E1 ưu tiên Bổ sung giọng. Rê qua hai nút công cụ hoặc thử Tab từ E1 đến E12 và E13. Enter thực hiện thao tác, Esc về E1.
- Action có hai thuộc tính Type và State. Sáu trạng thái gồm mặc định, rê chuột, đang nhấn, focus bàn phím, đang xử lý và vô hiệu hóa. Field có gợi ý, hướng dẫn và lỗi kèm biểu tượng. Nunito dùng các cỡ 13, 15, 17, 21, 27 và 33 px. ExtraBold dành cho tiêu đề.

Trong bản mẫu, bấm hàng sách đầu tiên mô phỏng nhấp chuột phải. `Shift+F10` cũng được gắn cho hàng này. Tệp, số token, tên giọng, dung lượng và thời gian là dữ liệu minh họa. Các màn có trạng thái định sẵn. Chưa mô phỏng mọi tổ hợp lựa chọn, nhập chữ tùy ý, kéo thả thật, phát tiếng, thao tác tệp hoặc gọi dịch vụ. Phím Home về mục lục chỉ phục vụ duyệt Figma.

Bản 02 đã được duyệt. Xem [kết quả kiểm tra Native 40](../../native/ACCEPTANCE.md) để phân biệt các tình huống đã chạy với những bước còn cần kiểm tra trên máy sạch.
