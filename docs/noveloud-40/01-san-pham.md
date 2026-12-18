# Noveloud 40 · Từ EPUB đến sách nói

**Phạm vi đã chốt qua 51 quyết định.** Đây là yêu cầu cho bản kế tiếp. Bản 39 vẫn là mốc đối chiếu. Duyệt thiết kế trong Figma trước khi thay đổi ứng dụng, dữ liệu hay bộ cài. Xem [kiến trúc](02-kien-truc.md), [nghiệm thu theo giai đoạn](03-ke-hoach.md) và [hướng dẫn thử prototype](README.md).

## Kết quả người dùng cần

Một người có EPUB và giọng đọc phù hợp thả sách, kiểm tra lựa chọn đã điền rồi bấm **Tạo Audio**. Kết quả mặc định là một M4B có bìa và mục lục dùng được trên điện thoại. Với sách ngoại ngữ, người dùng có thể dừng ở EPUB dịch, tự sửa rồi tạo Audio, hoặc cho chạy liên tục. Không buộc đọc sách, học cách phân vai hay mua dịch vụ AI để dùng giọng cục bộ.

## Giao diện và dự án

| Quyết định | Hành vi cần đạt |
|---|---|
| Q1 | Vào thẳng Tạo Audio. Logo trở về đây. Thanh chính gồm Tạo Audio, Dịch truyện, Tác vụ, Thư viện và Cài đặt. Bên dưới vùng nhập có tiến độ và dự án gần đây. |
| Q2 | Một sách hợp lệ dẫn thẳng tới giọng, định dạng, nơi lưu và nút tạo. Không hỏi chọn mục đích, không thêm bước lưu hoặc xác nhận cho TTS cục bộ. |
| Q3 | Mặc định Một giọng. Nhiều giọng tự phân tích và chọn vai. Bỏ chế độ phân vai thủ công từ đầu. |
| Q4 | Bỏ trình đọc và nghe độc lập, toàn màn hình đọc, hẹn giờ, mini-player và tiếp tục đọc. Giữ biên tập, đối chiếu song ngữ, nghe mẫu, kiểm chương và mở kết quả. Không xóa lịch sử cũ khi ẩn UI. |
| Q5 | Thư viện quản lý dự án theo trạng thái. Nhấp phải trên bìa, hàng hoặc thẻ, hoặc dùng Shift+F10. Menu theo ngữ cảnh gồm Tạo Audio, Dịch truyện, sửa nội dung, thông tin, xem phân vai đã có, mở kết quả, xóa. Bỏ dấu ba chấm và Thêm tập ở mọi lối vào. Sách nhiều tập cũ vẫn mở được. Tải lại dùng mũi tên vòng xoay lúc quét. Chọn thư mục dùng hình thư mục. Cả hai có tooltip, tên trợ năng và focus. |
| Q6 | Xóa dự án cần xác nhận có tên sách, cảnh báo bản dịch chưa xuất, nêu bản sao nguồn nội bộ, bản dịch, phân vai, tiến độ và cache riêng sẽ mất. Không xóa tệp gốc của người dùng, kết quả đã xuất, model, giọng hoặc tài nguyên chung. Hủy giữ nguyên. Tải lại không làm dự án đã xóa xuất hiện lại. |
| Q7 | Dịch là hành trình độc lập. Có thể xuất EPUB dịch rồi dừng. Tạo Audio từ bản dịch đã chọn mà không nhập lại. |
| Q8 | Hover, click hoặc bàn phím mở Cài đặt. Chung, Audio, API, Dịch thuật, Lưu trữ, Nâng cao và Giới thiệu mở thẳng từng mục. Studio chuyển vào Audio, gồm TTS và mọi mặc định đầu ra. Lưu trữ quản lý thư viện, cache và cùng đường dẫn xuất mặc định. Dự án có thể ghi đè riêng. |
| Q19 | Ưu tiên EPUB và tiếp tục nhận các định dạng đang hỗ trợ qua trình chọn. Bỏ sách mẫu ở giao diện thường. Dán văn bản dành cho nghe thử giọng trong Audio. |
| Q31 | Sau khi nhập, cột trái có bìa, tên, tác giả, chương, số ký tự, ngôn ngữ và Đổi sách. Cột phải có cấu hình, nghe thử, nâng cao. Chân cố định có ước lượng thời lượng khi đủ dữ liệu và hành động chính. Cửa sổ hẹp xếp một cột cuộn. |
| Q32 | Kế thừa Figma 39, Nunito, nền tím mực, nút tím, hải đăng, SVG đồng bộ, văn ngắn. Giao diện hỗ trợ 14 locale độc lập với ngôn ngữ sách, dịch và TTS. |
| Q46 | Lưu dự án khi bắt đầu hoặc đưa vào hàng đợi. Đọc thử tệp chưa tạo dự án. Nếu trùng nội dung, cho tiếp tục hoặc tạo dự án mới. Không nhập đè bản cũ. |

## Giọng đọc, hiệu năng và thành phẩm

| Quyết định | Hành vi cần đạt |
|---|---|
| Q9 | Theo ngôn ngữ của văn bản sắp đọc, chọn model và giọng mặc định tương thích, rồi mới đề xuất giọng đã cài. Cho đổi và nghe thử. Thiếu model thì tải rồi trở về sách. |
| Q10 | Tự gán toàn bộ. Khi thiếu, báo số giọng thiếu, nhóm giới tính và chất giọng cần bổ sung, có Bổ sung giọng hoặc Dùng lại giọng phụ. |
| Q11 | Hồ sơ có đúng năm nhóm thông tin người dùng sửa được gồm tên, giới tính, chất giọng, các giọng cảm xúc, ngôn ngữ. |
| Q12 | M4B nguyên cuốn mặc định có chương, bìa nếu có và metadata. MP3 theo chương đánh số, MP3 nguyên cuốn, các định dạng cũ nằm ở nâng cao. |
| Q13 | Tạo thư mục theo tên sách trong nơi xuất mặc định. Chỉ xuất định dạng đã chọn. MP3 từng chương nằm trong thư mục MP3. Tên trùng thêm số phiên bản, không ghi đè. |
| Q21 | Mỗi hồ sơ nhân bản cần mẫu bình thường. Mỗi cảm xúc có thể thay, thêm, nghe riêng. Thiếu cảm xúc dùng mẫu thường. Một hồ sơ chỉ tính một giọng, bảo toàn 33 hồ sơ OmniVoice đã có khi nâng cấp. |
| Q22 | Giữ vai chính, vai thường xuyên và người kể độc lập trước. Nếu chia sẻ, ưu tiên nhân vật phụ hiếm gặp, tránh hai người đối thoại chung giọng. Báo rõ thiếu vai chính. |
| Q23 | Mặc định hỏi khi thiếu. Có thể đặt tự dùng lại giọng phụ hoặc gác sách sang một bên. Hàng đợi tiếp tục việc độc lập. |
| Q24 | AI chọn cả người kể. Ngôi thứ nhất dùng cùng hồ sơ nhân vật đang kể. Góc nhìn thay đổi theo chương hoặc cảnh. Ngôi thứ ba có thể là giọng riêng. Cho đổi kết quả nếu muốn. |
| Q25 | So từ khóa đơn thuần không đủ. Dùng phương án Q33 với cả khả năng từ chối gán, không đoán dựa vào tên hồ sơ. |
| Q26 | Tự động ưu tiên GPU tương thích. Có CPU, GPU và nâng cao. Thiếu VRAM thì giảm tải hữu hạn trước khi đề nghị CPU. Không âm thầm đổi giọng. |
| Q27 | Setup cài ứng dụng, không có bước chọn model. Giữ nâng cấp, bảo trì và nhận lại dữ liệu. Tải model tại Audio hoặc từ sách đang thiếu. Hiển thị dung lượng và thiết bị thực tế. |
| Q33 | Sau khi tổng hợp nhân vật, gửi ID tạm, giới tính, mô tả, cảm xúc và ngôn ngữ của giọng tương thích cho AI chọn, không gửi WAV, tên thật hay đường dẫn. Phân biệt phù hợp, gần phù hợp và thiếu. Bổ sung giọng chỉ xét lại vai cần thiết. |
| Q34 | Chất giọng chứa thẻ tuổi, âm sắc, phong thái và mô tả tự do. Các thẻ đều tùy chọn. |
| Q35 | Người dùng có thể mở kết quả, nghe thử, đổi giọng từng vai. Lựa chọn của họ được giữ khi phân vai lại. |
| Q41 | Kiểm tra hoặc tạo lại từng chương. Dùng lại chương hợp lệ, đóng gói bản mới, báo trước nếu cần tổng hợp phần đã dọn. |
| Q47 | Chọn B. Giữ dữ liệu phục hồi việc chưa xong. Sau khi xác minh đầu ra, dọn WAV tạm, giữ audio chương nén tối đa 30 ngày trong hạn mức 30 GB. Có chỉnh hạn và dọn thủ công. Không dọn dữ liệu dự án hay file thành phẩm. |

## Dịch, API và quyền quyết định

| Quyết định | Hành vi cần đạt |
|---|---|
| Q16 | AI trả bản dịch cùng thuật ngữ phát hiện. Tích lũy theo chương, tôn trọng sửa tay và khóa. |
| Q17 | Tự động là mặc định. Có hiện đại, tiên hiệp và huyền huyễn, kiếm hiệp và cổ trang, light novel, văn học phương Tây, sát nghĩa và hướng dẫn tùy chỉnh. |
| Q18 | Mặc định xuất EPUB, tùy chọn tự tạo Audio sau dịch. Chọn trước giọng hoặc nhiều giọng, nơi lưu, định dạng. Hoàn thành EPUB vẫn được ghi nhận nếu Audio lỗi. |
| Q28 | Nhiều kết nối trong Cài đặt → API. Chọn chung hoặc tách model dịch, nhân vật, cảm xúc và chọn giọng theo khả năng giao thức. Kiểm tra kết nối riêng. Khóa lưu ở Windows Credential Manager. |
| Q29 | Thiếu API thì toast nêu dịch vụ và nút Thiết lập API. Lưu xong quay đúng sách, ngôn ngữ, phạm vi và tùy chọn. Không tự gọi dịch vụ khi lưu kết nối. |
| Q30 | Chỉ hiển thị token. Gỡ nhập đơn giá, tỷ giá, tiền ước tính và giới hạn ngân sách khỏi trải nghiệm. |
| Q36 | Ngữ cảnh gọn gồm thuật ngữ liên quan, xưng hô, tóm tắt trước đó khi cần và phong cách. Không gửi lại toàn sách ở từng lượt. |
| Q37 | Bảng mới, dùng lại hoặc nhập từ tệp. Khóa mục để áp dụng cho phần chưa dịch. Không sửa các chương đã xong trong im lặng. |
| Q38 | Nhiều giọng sau dịch chỉ phân tích bản dịch cuối đã lưu, gồm sửa tay. Không dùng phân vai gốc và không đọc xen câu gốc khi dịch thiếu. |
| Q39 | Chắc chắn chưa gửi thì kết nối lại tối đa 3 lần. Khóa sai, hạn mức, 429, mất phản hồi thì giữ tiến độ, chỉ rõ cách khắc phục. Sửa JSON cục bộ trước. Kết quả chưa rõ cần người dùng chủ động chọn gửi lại. Không tự đổi nhà cung cấp. |
| Q40 | Một dòng tổng token ước tính, mở chi tiết vào và ra theo bước hoặc theo lô. Ghi số thực khi nhà cung cấp trả. Thiếu thông tin dùng trạng thái chưa rõ. |
| Q44 | Tuần tự trong sách để chương sau nhận ngữ cảnh đã lưu. Song song chỉ giữa các sách độc lập khi bật nâng cao và trong giới hạn dịch vụ. |
| Q45 | Ưu tiên giữ cấu trúc EPUB, bìa, ảnh, liên kết, chú thích, định dạng, tác giả, metadata và mục lục. Nếu không an toàn, báo rõ phần thay đổi và cho chọn dựng EPUB chuẩn. |
| Q48 | Nhấn Bắt đầu dịch hoặc Tạo Audio là thao tác chạy quy trình đã chọn. Không hộp xác nhận API, kể cả giữa các bước tự động. Thay đổi đích hoặc phạm vi đưa về màn cấu hình để bắt đầu với lựa chọn mới. Không gửi lại kết quả chưa rõ chỉ vì khởi động lại. |
| Q50 | Gửi toàn bộ văn bản trích xuất thuộc phạm vi dịch theo từng phần, kể cả đoạn nghi rác. AI làm sạch trong lượt dịch, ghi lý do bỏ hoặc gộp. Không dịch thiếu, tóm lược hay bịa nội dung. Giữ ảnh thật độc lập với việc bỏ thông báo ảnh lỗi. Một giọng trực tiếp vẫn ngoại tuyến. |
| Q51 | Khi tạo Audio, bỏ bìa, trang bản quyền, điều hướng và mục lục đã nhận diện chắc chắn. Lời giới thiệu, ghi chú tác giả có tùy chọn. Đọc lời tựa, chương và ngoại truyện. Giữ nội dung có giá trị trong EPUB. Phần không chắc chắn giữ để kiểm tra. |

## Tác vụ và bàn giao

| Quyết định | Hành vi cần đạt |
|---|---|
| Q14 | Nhận nhiều tệp hoặc thư mục, áp dụng cấu hình chung, mỗi sách một dự án. Xếp tuần tự mặc định, đổi thứ tự, tạm dừng, tiếp tục, hủy riêng. Lỗi một sách không chặn sách độc lập. |
| Q15 | Sau gián đoạn hiển thị hoàn thành bao nhiêu chương, Tiếp tục, Để sau, Hủy tác vụ. Khôi phục từ đoạn hợp lệ gần nhất và đối soát AI trước khi chạy. |
| Q20 | Tác vụ có huy hiệu số đang chạy và đang chờ, trang riêng cho tiến trình, tạm dừng, cần xử lý, hoàn thành và lỗi. Có thể chuyển màn khi chạy. |
| Q42 | Đóng khi đang chạy cho chọn chạy ở khay hoặc tạm dừng rồi thoát, có ghi nhớ. Khi rảnh thì thoát. Thông báo Windows nếu được phép. |
| Q43 | Triển khai theo bảy giai đoạn có điều kiện nghiệm thu và bằng chứng, ưu tiên luồng một giọng. |
| Q49 | Yêu cầu, kiến trúc, kế hoạch, trang Figma mới và prototype trước. Chỉ viết Native sau khi người dùng duyệt thiết kế. Giữ bản cài và Figma 39. |

## Ví dụ kiểm tra làm sạch

| Đầu vào theo thứ tự | Kết quả cần có |
|---|---|
| Hai dòng `第128章 突破` liên tiếp | Một tiêu đề “Chương 128. Đột phá” liên kết tới cả hai dòng nguồn. |
| `[图片加载失败]` cạnh nút ảnh hợp lệ | Loại thông báo. Giữ ảnh ở vị trí cũ trong EPUB. |
| `萧炎缓缓睁开了双眼。` | “Tiêu Viêm chậm rãi mở hai mắt.” Dùng đúng tên đã khóa. |
| Dòng mời bấm trang tiếp theo, quảng cáo lặp | Bỏ khỏi bản dịch và Audio, giữ điều hướng EPUB chức năng. |
| Nhân vật nói “Ảnh không tải được”, địa chỉ web là tình tiết truyện | Giữ đủ lời thoại và địa chỉ. Không lọc bằng cách xóa mọi dòng chứa từ khóa. |
