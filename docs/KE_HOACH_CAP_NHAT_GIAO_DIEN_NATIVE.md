# Kế hoạch cập nhật giao diện Noveloud Native

**Trạng thái** · Đã triển khai qua giai đoạn 5 trên Windows. Đang nghiệm thu nội bộ, chưa có kết quả thử với năm người mới và Windows sạch. Các mục đã đánh dấu phản ánh phần triển khai và kiểm tra ghi trên từng dòng. Mốc so sánh là [m6-internal-34](../native/ACCEPTANCE.md#studio--m6-internal-34).

**Mục tiêu** · Người chưa biết về AI và công nghệ tổng hợp giọng nói có thể tự mở EPUB, nghe thử bằng giọng phù hợp và lưu cuốn sách nói đầu tiên. Khi cần dịch hoặc phân vai, họ biết dữ liệu nào sẽ rời máy và bước nào có thể phát sinh phí.

[Tổng quan Figma](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=5-2) · [Ba màn hình có lớp chỉnh sửa](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=3-2) · [Hành vi Native hiện tại](../native/README.md) · [Kế hoạch chuyển đổi Native](KE_HOACH_CHUYEN_DOI_NATIVE.md)

Kế hoạch này bổ sung phần trải nghiệm cho M5 và M6. Giữ các điều kiện bảo toàn dữ liệu, kiểm chứng và phát hành của kế hoạch chuyển đổi. Phạm vi gồm Studio, trình đọc, bộ cài và trình quản lý giọng trên Windows.

[Nghiệm thu bản 36c](../native/ACCEPTANCE.md#studio--m6-internal-36c) · [Mục lục Figma](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=13-125) · [Ba khung điều hướng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=10-2) · [36 màn hình Slint](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=13-2) · [Ba khung xác nhận và phân vai](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=12-2)

Các khung nhóm 14 và 16 là bản thiết kế có lớp chỉnh sửa được. Nhóm 15 là ảnh chụp giao diện dùng dữ liệu tổng hợp, gồm các trạng thái mô phỏng đã ghi trên nhãn. Dùng ảnh Slint làm căn cứ khi bố cục khác với thiết kế.

## 1. Căn cứ và thứ tự ưu tiên

Đánh giá thiết kế bản 34 theo 10 tiêu chí Nielsen đạt **23/40**. Đây là nhận định qua Figma. Chưa có số đo về tỷ lệ hoàn thành hay thời gian thao tác của người dùng thật. Dùng 78 ảnh trong Figma để so sánh trước và sau, giữ nguyên bản gốc khi dựng phương án mới.

| Ưu tiên | Điểm vướng quan sát được | Thay đổi cần kiểm chứng |
|---|---|---|
| 1 | Nút nổi bật nhất ở trang đầu mở sách mẫu. Chọn ngôn ngữ bản đọc lúc nhập dễ khiến người dùng nghĩ sách sẽ được dịch ngay. | Đưa **Mở sách của tôi** lên trước. Sau khi chọn tệp, cho chọn rõ đọc, tạo audio nguyên tác hoặc dùng AI. |
| 2 | Chọn sách chủ yếu qua danh sách tên, khó tìm lại cuốn đang nghe. | Thêm thư viện có bìa, tìm kiếm, tiến độ và **Nghe tiếp**. |
| 3 | Phải hiểu tên model, mã giọng và thiết lập API trước khi biết kết quả sẽ ra sao. | Đề xuất giọng theo ngôn ngữ và máy, cho nghe thử sớm, tách cấu hình nâng cao. |
| 4 | Dịch, thêm tập và quản lý phiên bản nằm sâu trong Cài đặt. | Đặt thao tác theo từng sách ngay tại thư viện và Studio. |
| 5 | Công cụ phân vai và xuất tệp chiếm chỗ khi đọc. | Tách chế độ Đọc, Nghe và Biên tập, giữ vị trí khi chuyển. |

**Mốc kiểm chứng đầu tiên** là một EPUB tiếng Việt, một giọng đã cài và một tệp MP3 xuất được. Sau đó thử lại khi máy chưa có giọng. Chưa cần hoàn thiện thư viện kiểu lưới, bảng giá hoặc trình phát mở rộng để kiểm chứng hành trình đầu tiên.

## 2. Những hành trình phải phân biệt

| Nhu cầu | Đường đi đề xuất | Điều người dùng cần biết trước khi bấm |
|---|---|---|
| Đọc nguyên tác | Mở sách → Thêm vào thư viện → Đọc | Sách được lưu trên máy. Chọn ngôn ngữ không tự dịch. |
| Tạo nhanh một tệp nghe | Mở sách → Tạo audio trực tiếp → Chọn giọng → Nghe thử → Lưu MP3 | Đọc nguyên tác tại máy. Chế độ trực tiếp không thêm sách vào thư viện. |
| Làm sách nói để biên tập lâu dài | Thư viện → Chọn sách và bản đọc → Tạo sách nói → Phân vai nếu cần → Nghe thử → Xuất | Có thể làm một chương, một tập hoặc toàn bộ chương đã chọn. |
| Dịch và nghe bằng tiếng Việt | Mở EPUB ngoại ngữ → Dịch sách → Chọn tiếng Việt → Xem phạm vi và phí → Xác nhận → Kiểm tra bản dịch → Tạo sách nói | Phần dịch có thể gửi nội dung đến nhà cung cấp. Tạo giọng cục bộ là bước riêng. |
| Tiếp tục công việc | Trang chủ → Sách gần đây → Nghe tiếp hoặc Xem tác vụ | Phân biệt phát lại audio, tiếp tục xử lý và chạy lại có thể tính phí. |

Khi chọn nhiều tệp, hỏi rõ **Nhiều sách độc lập** hoặc **Các tập của cùng một sách** nếu cả hai cách đều dùng được. Cho xem thứ tự và số chương trước khi chạy. Giữ nguyên thứ tự của sách đã lưu.

## 3. Điều hướng và mức độ chi tiết

| Khu vực | Chức năng chính |
|---|---|
| Trang chủ | Mở sách, nghe tiếp, sách gần đây, tác vụ đang chạy và sách mẫu. |
| Thư viện | Tìm và lọc sách, mở bản đọc, quản lý tập và phiên bản theo sách. |
| Đọc và nghe | Mục lục, văn bản, đối chiếu, trình phát, dấu trang và vị trí gần nhất. |
| Studio | Phân tích và dịch, biên tập từng đoạn, nhân vật, phân vai, tạo và xuất sách nói. |
| Giọng đọc | Nghe mẫu, cài hoặc sửa bộ giọng, tạo giọng riêng, quản lý giọng đã lưu. |
| Cài đặt | Chung, đọc và nghe, giọng mặc định, nhà cung cấp AI, thư mục dữ liệu, lịch sử, sao lưu và khôi phục, nâng cao, giới thiệu. |

Dùng cùng tên, biểu tượng và trạng thái đang chọn trên mọi trang. Cửa sổ hẹp có thể thu gọn thanh điều hướng nhưng vẫn phải có cách xem tên mục. Khi quay lại, giữ sách, phiên bản, ngôn ngữ bản đọc, chương và vị trí đang xem.

**Cơ bản** là giao diện mặc định cho người mới. Mỗi bước chỉ hỏi điều cần để đi tiếp. **Nâng cao** mở thêm tùy chọn ngay trong bước liên quan. Thu gọn phải giữ giá trị đã chọn và tóm tắt tùy chọn ảnh hưởng đến phí, phạm vi xử lý hoặc tệp đầu ra. Luôn hiển thị cảnh báo gửi dữ liệu, ghi đè, xóa và phí dù đang ở chế độ nào.

## 4. Lộ trình triển khai

### Giai đoạn 1 · Từ EPUB đến lần nghe đầu tiên

[Trang bắt đầu và nhập sách](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-7) · [Bộ cài và model](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-170) · [Tạo audio](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-128)

- [ ] Ghi lại hành trình của người mới trên bản 34 để đối chiếu với bản 35. Chưa có người thử thật.
- [x] Dựng [sáu khung thử trên Figma](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=8-2) cho luồng mở sách, nghe thử và lưu MP3 ở kích thước rộng và hẹp.
- [x] Đặt **Mở sách của tôi** làm hành động chính. Giữ **Mở sách mẫu** để thử ngoại tuyến. Hiển thị **Thêm vào thư viện**, **Tạo sách nói** và **Dịch sách** sau khi chọn EPUB.
- [x] Mở **Phân vai** từ tùy chọn của sách có dữ liệu nhân vật hoặc từ **Giọng đọc**.
- [x] Với một EPUB, hiển thị tên sách và số chương đọc được. Gợi ý ngôn ngữ theo thông tin trong sách, cho sửa và yêu cầu xác nhận nếu thiếu mã phù hợp.
- [x] Đổi **Model TTS** thành **Chọn bộ giọng đọc**. Hiển thị tên, ngôn ngữ và dung lượng. Trình quản lý giọng trong Native hiển thị tình trạng cài đặt. Lọc giọng theo ngôn ngữ gốc, độc lập với ngôn ngữ giao diện.
- [x] Giải thích đề xuất bộ giọng dựa trên ngôn ngữ sách, bộ giọng đã cài và CPU. Chưa xếp hạng theo chất lượng phát âm.
- [x] Nếu không có bộ giọng tương thích, cho mở trình cài từ sách đang chọn. Chọn sẵn một gợi ý theo ngôn ngữ gốc. Chỉ tải khi người dùng xác nhận. Giữ bản thu của sách mẫu riêng với phần nghe thử tổng hợp từ sách đã chọn.
- [ ] Thử cài mới trên Windows sạch, hủy và thử lại. Xác minh giữ đúng sách và ngôn ngữ khi quay về. Kiểm tra trường hợp đã có bộ đọc nhưng thiếu mẫu giọng cá nhân.
- [x] Cho nghe thử phần đầu bằng giọng đã chọn trước khi lưu. Hiển thị **MP3 · Phổ biến** và **M4B · Có mốc chương**. Gom mã giọng, SML và stereo vào **Tùy chọn nâng cao** ở luồng tạo trực tiếp.
- [x] Ở luồng tạo nhanh, đặt MP3 và M4B ở mức cơ bản. Mở **Tùy chọn nâng cao** để xem thêm định dạng. Nếu đã chọn một định dạng khác, vẫn giữ định dạng đó khi thu gọn. Ở Sản xuất, gom GPU và khoảng nghỉ vào phần nâng cao.
- [x] Khi lưu một bản audio, hiển thị tên tệp, **Phát tệp** và **Mở thư mục kết quả**. Nếu trùng tên, yêu cầu chọn tên khác và giữ tệp cũ.

**Bằng chứng bản 35** · [Tám ảnh Slint trên Figma](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=9-2) và [nhật ký nghiệm thu](../native/ACCEPTANCE.md#studio--m6-internal-35). EPUB mẫu tiếng Việt gồm hai chương đã qua bước nghe thử với âm lượng kiểm thử bằng 0 và xuất MP3. Cần thử thao tác mở tệp qua ứng dụng mặc định trên máy người dùng.

**Nghiệm thu** · Người mới nghe được một đoạn và xuất MP3 mở được mà không nhập khóa API. Thử cả máy có giọng và chưa có giọng, hủy cài giữa chừng, tệp lỗi và đích đã tồn tại. Kiểm tra rằng tạo trực tiếp không thêm sách vào thư viện và không có yêu cầu AI.

### Giai đoạn 2 · Trang chủ, thư viện và điều hướng

[Thư viện và trình đọc hiện tại](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-31) · [Cài đặt hiện tại](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-152)

- [x] Thống nhất điều hướng sáu khu vực ở mục 3. Giữ đường dẫn cũ đến chức năng quan trọng trong thời gian chuyển tiếp.
- [x] Làm thư viện dạng lưới và danh sách. Hiển thị bìa hoặc ảnh thay thế, tên sách, tác giả nếu có, bản đọc, chương gần nhất và hành động phù hợp.
- [x] Tách tiến độ đọc hoặc nghe khỏi số chương đã dịch và số chương có audio hợp lệ. Chỉ hiện thời lượng khi có dữ liệu. Phân biệt chưa tạo audio với chưa có thông tin.
- [x] Thêm tìm kiếm theo tên sách, tác giả và lọc theo trạng thái. Thiết kế riêng khi thư viện trống, đang tải, không có kết quả hoặc sách không còn truy cập được.
- [x] Mở thêm tập, phiên bản và lệnh dịch từ **Tùy chọn** của sách đủ điều kiện. Giữ đường dẫn cũ trong Cài đặt. Đưa MCP, kiểm tra phần cứng và xác minh model vào **Tùy chọn nâng cao**. Lịch sử số token vẫn có thể xem ngay.

**Nghiệm thu** · Thử thư viện 0, 1 và 100 sách mẫu, gồm sách trùng tên, tên dài, thiếu bìa và có nhiều bản đọc. Sau khi đóng và mở lại, **Nghe tiếp** mở đúng sách, bản đọc, chương và vị trí hợp lệ. Nếu audio đã thay đổi, cho người dùng chọn lại vị trí an toàn.

### Giai đoạn 3 · Dịch AI và minh bạch chi phí

[Phân tích và dịch](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-69) · [Ước tính EPUB bản 34](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-76)

- [x] Đưa **Dịch sách** ra trang sách và Studio. Tách thành bốn bước gồm chọn nguồn, chọn tác vụ, chọn ngôn ngữ và xác nhận. Nếu chưa cấu hình nhà cung cấp, hướng dẫn thiết lập một lần rồi trở lại đúng bước.
- [x] Giải thích đầu ra của từng chế độ hiện có. Kiểm tra khả năng hỗ trợ **Chỉ dịch** trước khi đưa lựa chọn này vào giao diện. Không dùng **Dịch lại** để thay thế cho lần dịch đầu tiên.
- [x] Giữ ước tính đầu vào, đầu ra và tổng đã có. Ghi rõ dự tính của bản 34 áp dụng cho cả sách theo bước đã chọn. Đưa SHA-256, địa chỉ API, JSON Schema, Streaming và số luồng vào chi tiết nâng cao.
- [x] Khi tiếp tục, tách số đã dùng, phần còn lại dự kiến và chi phí phát sinh. Chỉ trừ phần có biên nhận hợp lệ khớp với sách, phiên bản và cấu hình. Nếu thiếu bằng chứng, ghi **Chưa xác định được phần còn lại**.
- [x] Chỉ hiện chi phí USD khi có đơn giá đúng nhà cung cấp và model, kèm nguồn và ngày cập nhật. Chỉ quy đổi VNĐ khi có tỷ giá và thời điểm áp dụng. Thiếu giá thì ghi **Chưa có thông tin đơn giá**. Ước tính thời gian cần lịch sử xử lý tương đương.
- [x] Trước khi gửi, tóm tắt sách, chương, dữ liệu gửi đi, nhà cung cấp, model, chi phí và hành động. Đổi nguồn hoặc phạm vi phải xóa xác nhận cũ. Tách **Tiếp tục**, **Gửi lại** và **Chạy lại từ đầu**.

**Nghiệm thu** · Dùng máy chủ giả kiểm tra lần đầu, cùng ngôn ngữ, chỉ phân tích, tiếp tục sau gián đoạn, thiếu đơn giá, HTTP lỗi và mất kết nối khi chưa rõ kết quả. Bước xem ước tính không gửi sách. Không tự gửi lại yêu cầu có nguy cơ tính phí trùng. Người thử chỉ ra được bước nào có phí trước khi xác nhận.

### Giai đoạn 4 · Đọc, nghe và biên tập

[Đọc song ngữ](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-41) · [Trình phát hẹp](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-68) · [Nhân vật và lời thoại](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-97)

- [x] Tách **Đọc**, **Nghe** và **Biên tập**. Đọc ưu tiên văn bản, cỡ chữ, màu nền và mục lục. Nghe ưu tiên vị trí, điều khiển phát và đoạn đang đọc. Biên tập giữ bố cục bốn cột khi đủ rộng, đối chiếu và sửa từng câu.
- [x] Giữ waveform, tua 15 giây, dấu trang và tự cuộn. Làm rõ cách tìm lại dấu trang, nghe riêng một đoạn và nghe tiếp từ đoạn đó.
- [x] Bổ sung lần lượt chuyển chương, tự phát chương kế, âm lượng, tốc độ 0,5×–3×, hẹn dừng sau 15/30/60 phút hoặc cuối chương. Kiểm tra đồng bộ tô sáng và mốc thời gian khi đổi tốc độ.
- [x] Dựng chế độ nghe toàn màn hình có bìa và trình phát thu nhỏ khi sang trang khác. Kiểm tra trường hợp thiếu audio ở chương kế tiếp.
- [x] Dùng bảng **Nhân vật · Giọng đọc · Nghe thử** thay cho việc bắt buộc nhập cú pháp phân vai. Giữ lựa chọn một giọng cho cả sách, gán cục bộ cho vai trống và xác nhận riêng nếu nhờ AI gợi ý.
- [x] Hiển thị màu, tên vai, số đoạn và số chương có lời của nhân vật. Cho nghe thử chỉ dẫn nháp trước khi lưu, gồm vai, cảm xúc nếu bộ giọng hỗ trợ và khoảng nghỉ. Dùng nhãn để phân biệt bản nháp và bản đã lưu.

**Nghiệm thu** · Đổi chế độ và thu hẹp cửa sổ vẫn giữ vị trí. Không mất bản nháp, đổi giọng đã khóa hoặc phát nhầm audio cũ sau khi sửa. Thử một giọng, nhiều vai, thiếu giọng và chuyển chương khi đang nghe.

### Giai đoạn 5 · Hoàn thiện và kiểm thử với người dùng

[Ngôn ngữ](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-229) · [Gỡ cài đặt](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=2-208) · [Giọng, lịch sử và ngoại lệ](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=6-2)

- [x] Đối chiếu từng nhóm màn hình với Figma, bổ sung trạng thái trống, tải, tạm dừng, hủy, lỗi, thử lại và hoàn tất. Dùng dữ liệu minh họa, bỏ đường dẫn cá nhân, khóa và nội dung sách thật.
- [x] Với tiến trình, ghi rõ đơn vị như **Đã tạo audio 2/5 chương**. Phân biệt đang yêu cầu dừng, đã tạm dừng và đã hủy. Nêu kết quả nào còn được giữ.
- [x] Thêm hướng xử lý cho lỗi nhập EPUB, thiếu giọng và lỗi tác vụ. Đặt thông tin gốc của lỗi tác vụ chung trong **Chi tiết kỹ thuật**. Các lỗi nghiệp vụ có cách xử lý riêng vẫn giữ thông báo cụ thể.
- [x] Kiểm tra lưu trữ giọng bằng dữ liệu mẫu và thử giao diện gỡ ứng dụng với 14 ngôn ngữ. Kiểm tra lựa chọn xóa model dùng chung, lệnh Quay lại và xác nhận riêng. Thử gỡ thật trên Windows sạch vẫn là bước nghiệm thu riêng.
- [x] Chạy các kịch bản tự động ở mục 6, ghi ảnh và giới hạn. Xem [phiếu thử người mới và máy sạch](THU_NGHIEM_NGUOI_DUNG_NATIVE.md).

- [ ] Thử độc lập với năm người mới. Đo số người tự hoàn tất, thời gian thao tác, thời gian chờ, mức hiểu phí và khả năng tìm lại sách. Chưa có dữ liệu để đánh giá các ngưỡng 4/5 và 5/5.
- [ ] Thử Narrator, IME và chuyển DPI giữa các màn hình Windows thật. Kiểm tra phát âm và cảm xúc bằng tai, mở tệp qua ứng dụng mặc định và thao tác cài, hủy, thử lại, gỡ trên máy sạch.

## 5. Quy tắc áp dụng từ giai đoạn đầu

- **Nhận diện** · Giữ tím đậm, nền sáng, Nunito và ngọn hải đăng. Dùng minh họa ở trang chào, thư viện trống và hoàn tất. Giảm viền, bóng đổ và chi tiết trang trí trong vùng đọc.
- **Phân cấp** · Mỗi bước có một hành động chính nổi bật. Tách thao tác phụ, thao tác ít dùng và thao tác nguy hiểm. Không dùng riêng màu sắc hoặc tooltip để truyền đạt phí và rủi ro.
- **Chữ** · Thử tiêu đề trang 24–28 px, tiêu đề nhóm 17–20 px, nội dung 14–16 px, văn bản sách 18–24 px, nút 14–15 px và chú thích 13–14 px. Đánh giá trên kích thước thực trước khi chốt.
- **Thuật ngữ** · Ưu tiên **Tạo sách nói**, **Giọng kể chuyện**, **Khoảng nghỉ giữa các câu**, **Nơi lưu sách nói**. Giữ tên kỹ thuật trong phần chi tiết để người có kinh nghiệm tra cứu.
- **Quyền và dữ liệu** · Giữ thư viện WebApp gốc chỉ đọc, giữ khóa giọng, bản sửa, phiên bản và lịch sử trả phí. Không suy ra quyền gửi AI từ lựa chọn giao diện. Đổi ngôn ngữ giao diện không đổi nguyên tác, đích dịch hoặc giọng.
- **Triển khai** · Slint hiển thị và nhận thao tác. Rust xử lý tác vụ, dữ liệu và kiểm tra quyền. Kiểm kê dữ liệu hiện có trước khi thêm lưu trữ cho tiến độ, thời lượng, giá hoặc lịch sử. Nếu đổi SQLite, thử nâng cấp, sao lưu và phục hồi trên bản sao.

## 6. Cách đo và quyết định hoàn tất

Các ngưỡng dưới đây là mục tiêu đề xuất cho vòng thử đầu tiên. Dùng cùng bộ sách mẫu và điều kiện máy khi so sánh với bản 34.

| Bài thử | Điều kiện đạt đề xuất |
|---|---|
| Người mới tạo MP3 | Ít nhất 4/5 người chưa dùng Noveloud mở EPUB tiếng Việt, nghe thử và tìm được MP3 đã xuất mà không cần hướng dẫn. Ghi riêng thời gian tải model và thời gian thao tác. |
| Hiểu chi phí | Cả 5 người phân biệt được nhập sách trên máy với gửi sách đi dịch và nhận ra khi chưa có đơn giá. Không có yêu cầu trả phí ngoài ý muốn. |
| Quay lại sách | Ít nhất 4/5 người tìm được cuốn đang nghe trong thư viện 100 sách và trở lại đúng chương mà không cần trợ giúp. |
| Phục hồi | Mỗi lỗi thử nghiệm có hành động tiếp theo. Thử lại không làm mất bản sửa, ghi đè tệp hoặc tự gửi lại yêu cầu chưa rõ kết quả. |
| Bố cục và tiếp cận | Kiểm tra 640 × 420, 920 × 720 và 1360 × 790 px logic, Windows 100%, 125%, 150%, 200%. Dùng bàn phím, kiểm tra tiêu điểm, đọc màn hình, giảm chuyển động và độ tương phản. Không che nút chính hoặc cảnh báo. |
| Ngôn ngữ và hồi quy | Kiểm tra đủ 14 ngôn ngữ giao diện với chuỗi dài và nhiều hệ chữ. Chạy kiểm thử Rust liên quan, kiểm tra Slint, ảnh kết xuất và thao tác trên bản đóng gói. Ghi rõ bài bỏ qua. |

Mỗi giai đoạn lưu bằng chứng gồm bản build, kịch bản, kết quả quan sát, ảnh trước và sau, vấn đề còn mở. Chấm lại cùng 10 tiêu chí Nielsen để đối chiếu với mốc 23/40. Ưu tiên kết quả hoàn thành tác vụ và an toàn dữ liệu khi quyết định chuyển sang bản mặc định.

### Đối chiếu UX sau khi triển khai

Đánh giá chuyên gia dựa trên ảnh kết xuất, thao tác kiểm thử và chức năng đã có. Điểm dùng cùng thang 0–4 của mốc 34. Các điểm dưới đây chưa đo mức hoàn thành của người dùng thật.

| Tiêu chí Nielsen | Bản 34 | Bản 36c | Căn cứ và giới hạn |
|---|---:|---:|---|
| Trạng thái hệ thống | 3 | 3 | Có chương, đoạn, thời gian nghe và trạng thái kiểm tra. Khi thiếu bằng chứng, một số tiến độ vẫn chưa xác định. |
| Ngôn ngữ đời thường | 1 | 3 | Tách đọc gốc, tạo sách nói và dịch. Các mục cấu hình nâng cao vẫn cần kiến thức về API. |
| Quyền chủ động | 3 | 3 | Có hủy, tạm dừng, nghe nháp, thoát toàn màn hình và xác nhận lại. |
| Nhất quán | 2 | 3 | Sáu khu vực dùng chung thanh điều hướng. Trên cửa sổ hẹp phải mở danh sách để chuyển một số khu vực. |
| Ngăn nhầm lẫn | 3 | 4 | Đổi phạm vi làm mất xác nhận cũ. Kiểm tra lại giọng khóa, biên nhận và bản thu trước khi dùng. |
| Nhận biết thao tác | 2 | 3 | Có bìa, tìm theo tác giả, lọc và tùy chọn của sách. Tên dài có thể bị rút gọn. |
| Hiệu quả | 3 | 4 | Có mốc giờ, nghe từng đoạn, phím tắt, tốc độ, hẹn giờ và quay lại vị trí nghe. |
| Phân cấp thị giác | 2 | 3 | Đọc không hiện cột phân vai. Trang dịch và trang cài đặt còn dài. |
| Khắc phục lỗi | 2 | 3 | Lỗi mở sách, thiếu giọng và lỗi kết nối có chỉ dẫn. Một số lỗi kỹ thuật vẫn dùng tiếng Anh. |
| Trợ giúp | 2 | 3 | Có mẫu ngoại tuyến, lý do chọn bộ giọng và tóm tắt trước khi gửi. |
| **Tổng** | **23/40** | **32/40** | Còn cần [vòng thử với năm người mới](THU_NGHIEM_NGUOI_DUNG_NATIVE.md). |

Với bảng màu thư viện, bảy cặp chữ và nền đã kiểm tra có tỷ lệ tương phản từ 6,36 đến 16,35 trên 1. Phạm vi gồm tiêu đề, chi tiết, chương, cảnh báo, chữ trên vùng tím, thanh điều hướng và bìa thay thế. Kết quả này chỉ áp dụng cho các cặp đã đo. Chưa kiểm tra toàn bộ trạng thái và công nghệ hỗ trợ trên Windows thật.
