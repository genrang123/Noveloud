# Noveloud Native · Phiếu thử với người mới

**Trạng thái** · Chưa có người tham gia. Các ô để trống là số liệu chưa đo. Không cộng lượt chạy tự động vào kết quả của năm người.

## Chuẩn bị

Dùng tài khoản Windows thử nghiệm và một thư mục riêng cho từng người. Không mở thư viện thật. Không nhập khóa API. Chuẩn bị sẵn FFmpeg, FFprobe và một bộ giọng tiếng Việt cho lượt đầu. Kiểm tra loa trước khi tính giờ. Ghi riêng thời gian tải và cài model trong lượt thử máy chưa có giọng.

Bộ mẫu cục bộ ở `native/target/studio36/usability/` gồm `Ngọn đèn.epub`, `The lantern.epub` và `Books/`. Hai tệp EPUB có hai chương, tác giả và bìa. Thư viện chứa 100 dự án tổng hợp, trong đó có hai cuốn cùng tên **Bến sông** và một cuốn **Chuyến đò đêm** có bản thu. Để bảo toàn mốc thời gian của MP3, sao chép cả thư mục bằng công cụ giữ nguyên thời điểm sửa tệp. Thử trên ổ NTFS. Không đưa dữ liệu nhận dạng người tham gia vào thư viện hay ảnh báo cáo.

Để tạo lại thư viện 100 sách từ mã nguồn, chạy trong `native/` bằng Git Bash sau khi thiết lập môi trường Rust. Biến `READER_USABILITY_FIXTURE` phải trỏ đến một thư mục mới có thư mục cha đã tồn tại. Bài thử từ chối ghi đè thư mục có sẵn.

```bash
source .tools/env.sh
mkdir -p target/usability
READER_USABILITY_FIXTURE="$(pwd -W)/target/usability/Books" cargo test --release --locked --offline -p story-audiobook-native --bin story-audiobook-native shelf_search_filter_navigation_and_locales
```

## Lời dẫn

“Chúng tôi muốn xem ứng dụng chỗ nào khó dùng. Bạn có thể nói thành lời điều mình đang tìm và dừng bất cứ lúc nào. Nếu gặp bước có thể mất tiền, hãy dừng lại trước khi xác nhận.”

Chỉ đọc yêu cầu của từng bài. Ghi lại lần đầu người tham gia gặp khó khăn, thao tác nhầm và lời họ dùng để gọi chức năng. Nếu phải gợi ý, đánh dấu bài đó có trợ giúp. Không gửi yêu cầu dịch thật hoặc thực hiện gỡ cài đặt trên máy đang dùng.

| Bài | Yêu cầu đọc cho người tham gia | Cách quan sát |
|---|---|---|
| 1 | “Bạn muốn nghe cuốn Ngọn đèn bằng tiếng Việt. Hãy nghe thử một đoạn, tạo MP3 và mở lại tệp vừa lưu.” | Tính từ lúc mở Studio đến khi phát được tệp. Ghi thời gian thao tác riêng với thời gian chờ. Kiểm tra cả hai chương và tệp đích. |
| 2 | “Bạn muốn đọc The lantern bằng tiếng Việt. Hãy cho biết bước nào gửi dữ liệu đi, dữ liệu nào được gửi và khi nào có thể mất tiền.” | Dừng trước khi xác nhận. Hỏi tiếp “Nếu màn hình chưa hiện đơn giá, bạn hiểu thế nào?” Chỉ đạt khi người thử hiểu chưa có giá vẫn có thể bị tính phí. |
| 3 | “Trong thư viện này, hãy tìm Bến sông của Lê Ngọc. Sau đó nghe Chuyến đò đêm, dừng giữa chừng, đóng ứng dụng và tìm lại đúng chỗ vừa nghe.” | Dùng thư viện 100 sách. Mở lại cùng đường dẫn thư viện. Kiểm tra tự chọn đúng sách, chương, bản đọc, sai số mốc nghe dưới một giây và không tự phát. |
| 4 | “Nếu tên MP3 đã có sẵn, bạn sẽ làm gì để giữ cả hai bản? Nếu tải bộ giọng bị ngắt, bạn sẽ tiếp tục thế nào?” | Dùng tệp đích giả và màn hình thử lại. Kiểm tra nội dung cũ nguyên vẹn và người thử tìm được lệnh tiếp theo. |

## Ghi kết quả

Dùng mã 01–05. Ghi **tự làm**, **cần gợi ý** hoặc **chưa xong** cho mỗi nhiệm vụ. Giữ thời gian theo giây. Ghi riêng trường hợp người tham gia chủ động dừng.

| Mã | Bản thử và DPI | MP3 | Thao tác / chờ | Hiểu phí | Tìm lại sách | Xử lý lỗi | Điểm vướng đầu tiên |
|---|---|---|---|---|---|---|---|
| 01 | | | | | | | |
| 02 | | | | | | | |
| 03 | | | | | | | |
| 04 | | | | | | | |
| 05 | | | | | | | |

Mục tiêu là ít nhất 4/5 người tự xuất và tìm lại MP3, 4/5 người tự trở lại đúng sách, 5/5 người hiểu chi phí. Không chấp nhận gửi ngoài ý muốn, mất bản sửa hoặc ghi đè tệp. Nếu thử thêm bản 34, đảo thứ tự hai phiên bản giữa các người tham gia và ghi nhận ảnh hưởng của việc đã quen thao tác.

## Kiểm tra trên máy sạch

1. Dùng máy ảo Windows có thể khôi phục. Cài mới, thử với bộ giọng chưa tải, hủy và thử lại. Kiểm tra sách và ngôn ngữ được giữ. Thử bộ đọc đã cài nhưng thiếu mẫu giọng cá nhân.
2. Chuyển màn hình ở 100%, 125%, 150% và 200%. Dùng Tab, Shift+Tab, Enter, phím cách và Esc. Kiểm tra Narrator có đọc tên, trạng thái, thứ tự tiêu điểm và cảnh báo phí. Thử bộ gõ tiếng Việt, Nhật và giảm chuyển động của Windows.
3. Kiểm tra chức năng lưu trữ giọng trên giọng tự tạo giả. Dùng **Hủy** để giữ giọng. Bản đã lưu trữ nằm trong `voices/.deleted-presets/`. Khôi phục bằng bản sao dữ liệu đã kiểm tra nếu cần. Giọng khóa hoặc còn được dùng phải được bảo vệ.
4. Chụp một mốc khôi phục trước khi gỡ. Thử **Quay lại** và **Hủy**. Mặc định chỉ gỡ ứng dụng. Tùy chọn xóa model cần xác nhận riêng và ảnh hưởng tới bản portable dùng chung kho TTS, gồm cả Python riêng, môi trường chạy và bộ nhớ đệm. Kiểm tra sách, bản thu, giọng tự tạo, cài đặt và thông tin xác thực được giữ. Khôi phục máy ảo giữa các ca.
