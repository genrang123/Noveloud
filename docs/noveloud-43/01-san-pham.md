# Noveloud 43 · Phạm vi đã chốt

[Hồ sơ bản 43](README.md) · [Kiến trúc](02-kien-truc.md) · [Kế hoạch](03-ke-hoach.md)

Người nghe có thể chưa từng đọc truyện. Sau lần kết nối đầu tiên, họ thả EPUB, kiểm tra nguồn đang hiện rồi bấm **Tạo Audio**. Noveloud lo việc chia văn bản, điều phối, diễn cảm, lưu tiến độ và ghép chương. Khi cần người nghe quyết định, màn hình nói rõ sách nào bị ảnh hưởng và phần nào đã được lưu.

## Các hành trình

| Người dùng muốn | Kết nối cần có | Kết quả |
|---|---|---|
| Đọc bằng một giọng trên máy | Model và giọng cục bộ phù hợp | Audio ngoại tuyến, không gọi LLM |
| Đọc bằng một giọng API | TTS | Audio không cần cài model, Python hay GPU |
| Đọc nhiều giọng | LLM phân tích và phân vai, một nguồn TTS cục bộ hoặc API | AI phân vai, hỏi khi thiếu giọng theo chính sách |
| Chỉ dịch | LLM dịch | Bản dịch đã lưu và EPUB nếu được chọn |
| Dịch rồi tạo Audio | LLM dịch, thêm phân vai nếu cần, một nguồn TTS | Bản dịch được lưu trước. EPUB đã xuất được giữ khi TTS lỗi |
| Xử lý cả thư mục | Cùng một nguồn TTS đã chọn cho lô | Chọn giọng theo ngôn ngữ từng cuốn, tách riêng sách cần xử lý |

## Những quyết định thay thế đề xuất trước

- Q57, Q71 và Q73 giới hạn kết nối ở bốn dịch vụ chính thức và máy chủ do người dùng tự triển khai. Bỏ proxy trung gian, biểu mẫu header, trình soạn request và cấu hình nhà cung cấp tùy ý. JSON/CSV ở Q11 chỉ là danh sách giọng cho máy chủ thiếu danh mục.
- Q72 thay Q59. Thêm từng khóa. Q44 thay phương án luân phiên. Ở chế độ tự động, chỉ hết hạn mức đã xác định mới được xét khóa kế tiếp. Sai khóa, mất mạng, lỗi quyền hoặc mất kết quả không đủ điều kiện. Q46 ưu tiên hơn đề xuất tự khôi phục ở Q40 khi kết quả không rõ.
- Q24 được hiểu theo phần mô tả và Q25. Người dùng duy trì **Giọng của tôi**, không tạo bộ vai. Q31 giới hạn cả đọc một giọng và AI phân vai vào tập đã lưu.
- Q38 và Q39 loại số dư, dự báo chi phí và điều kiện đủ tiền cho cả cuốn. Số ký tự trong tiến độ chỉ mô tả khối lượng đã làm. Giữ quy tắc riêng của API dịch đã có trên bản 42.
- Q41 giữ chính sách cache bản 42. Q54 yêu cầu tổng hợp lại cả cuốn khi đổi nhà cung cấp. Không trộn nguồn trong một thành phẩm. Q34 chỉ cho phép thay giọng trong cùng nguồn.

## Sổ quyết định Q1–Q80

| Mã | Hành vi cuối cùng |
|---|---|
| Q1 | ElevenLabs, MiniMax, OpenAI, Google Gemini TTS, OpenAI Compatible tự triển khai. |
| Q2 | Tăng lựa chọn chất lượng, tốc độ, chi phí, giọng nhân vật, khả năng dùng máy yếu và tận dụng tài khoản có sẵn. Không giả định thứ tự ưu tiên ngoài Q76. |
| Q3 | Mỗi cuốn chọn một nguồn cục bộ hoặc một kết nối TTS. Không tự đổi nguồn. |
| Q4 | Cài đặt → API gồm hai nhóm riêng cho LLM và TTS. Cho phép nhiều kết nối và tài khoản. |
| Q5 | Một thư viện cho giọng cục bộ và API. Danh mục giọng có thể đồng bộ từ nhà cung cấp. |
| Q6 | Hỗ trợ một giọng, nhiều giọng, cả hai sau dịch, nghe thử, tạo lại chương và chạy theo lô. |
| Q7 | Chỉ gửi đoạn cần đọc và thông số tối thiểu. Không gửi EPUB, đường dẫn, thông tin dự án hay WAV cá nhân. Khóa lưu trong Windows Credential Manager. |
| Q8 | Phạm vi cuối theo Q57 và Q71. |
| Q9 | Cho chọn khóa thủ công hoặc chạy dự phòng tự động theo Q44. Việc tự chuyển được giới hạn trong kết nối. |
| Q10 | Đồng bộ nền khi kết nối lần đầu, khi bấm Đồng bộ và sau 24 giờ nếu đang dùng. Giữ dữ liệu cũ khi lỗi hoặc ngoại tuyến. Không tạo audio khi đồng bộ. |
| Q11 | Ưu tiên endpoint giọng. Có danh sách chính thức theo model, nhập Voice ID và nhập JSON/CSV khi cần. Endpoint danh sách riêng chỉ thuộc cấu hình máy chủ tự triển khai theo Q71–73. |
| Q12 | Danh mục gồm giọng hệ thống, giọng tài khoản và tìm giọng công khai khi API hỗ trợ. |
| Q13 | Tìm kiếm, lọc nguồn/tài khoản, ngôn ngữ, giới tính, chất giọng, độ tuổi, yêu thích và loại giọng. Cuộn được tới cuối danh sách. |
| Q14 | Nghe mẫu phát tệp có sẵn và dùng cache. Tạo mẫu bằng văn bản chỉ khi chủ động bấm. Không tạo mẫu hàng loạt. |
| Q15 | Tên hiển thị, đặc điểm, yêu thích và quyền AI sử dụng lưu riêng trên máy. Đồng bộ giữ các sửa đổi này. |
| Q16 | Cho phép giọng đa ngôn ngữ khi model và giọng phù hợp. Không tự phân vai khi thiếu bằng chứng. |
| Q17 | Hỗ trợ REST, HTTP streaming, WebSocket, tác vụ bất đồng bộ, Speech tương thích OpenAI và OpenAI Realtime theo khả năng dịch vụ. |
| Q18 | Nguồn giọng đọc nằm trên Tạo Audio. Nhóm cục bộ và API cùng một danh sách, kèm Thêm kết nối. |
| Q19 | Nhớ nguồn dùng gần nhất. Luôn hiển thị nguồn trước khi chạy. Khi nguồn mất quyền, giữ sách và yêu cầu chọn lại. |
| Q20 | Nhớ giọng theo nhà cung cấp, model và ngôn ngữ, cách ly theo kết nối khi kiểm quyền. Dự án lưu lựa chọn thực tế. |
| Q21 | Thư viện chỉ chứa thuộc tính giọng. Thông số kỹ thuật riêng ở kết nối, lọc theo model. Xem Q29, Q42. |
| Q22 | Không có giao diện viết prompt cho từng vai. |
| Q23 | Dùng cảm xúc, chỉ dẫn hoặc thẻ được model hỗ trợ. Không hỗ trợ thì giữ giọng, đọc bình thường. |
| Q24 | Chỉ xét giọng đã lưu, tương thích và được cho phép. AI chỉ nhận mã tạm và đặc điểm cần thiết. |
| Q25 | Không có Bộ giọng theo thể loại. |
| Q26 | Tự chia theo giới hạn dịch vụ, đoạn và câu. Gom lời liên tục cùng giọng và cảm xúc, giữ thứ tự. Không có trình chỉnh từng phần tổng hợp. |
| Q27 | Một yêu cầu chỉ có một giọng, kể cả khi dịch vụ hỗ trợ đối thoại. |
| Q28 | Lưu quy tắc giới hạn theo nhà cung cấp/model/gói và tự điều phối. |
| Q29 | Ba vị trí gồm Thư viện giọng, Cài đặt API và Tạo Audio. Một cấu hình cho mỗi model của kết nối. Không có bộ preset kỹ thuật. |
| Q30 | Hiển thị tên model dưới nguồn, đổi trong Tùy chỉnh nâng cao. |
| Q31 | Giọng của tôi tách khỏi Khám phá giọng. Đồng bộ không tự thêm giọng dịch vụ vào thư viện cá nhân. |
| Q32 | Lần kết nối thành công đầu tiên mở Khám phá, nghe thử và chọn nhiều giọng để lưu. Được bỏ qua. |
| Q33 | Chuẩn hóa metadata có căn cứ từ mô tả. Cho sửa tay và để chưa xác định. Không suy đoán giới tính từ tên, không gửi mẫu giọng đi phân tích. |
| Q34 | Giọng mất quyền thì dừng cuốn đó. Cho thay trong cùng nguồn từ đây hoặc tạo lại phần đã dùng giọng cũ. |
| Q35 | Hướng dẫn cách đọc do ứng dụng xây dựng tự động. |
| Q36 | Một giọng không chạy LLM phân tích cảm xúc. |
| Q37 | Thiếu giọng mặc định hỏi. Giữ tùy chọn dùng lại giọng phụ và gác sách. Mở đúng danh mục tương thích cho vai thiếu. |
| Q38 | Không hiển thị dự toán tiền, credit, token TTS hoặc số dư. |
| Q39 | Không kiểm đủ hạn mức trước khi chạy. Khi hết khóa hợp lệ thì báo hết hạn mức và giữ tiến độ. |
| Q40 | Phân loại lỗi. Kết nối lại tối đa ba lần khi chắc chắn chưa gửi. Chờ khi bị giới hạn tốc độ, dừng khi sai khóa/quyền. Không tự phát lại kết quả chưa rõ. |
| Q41 | Dùng chung cache cục bộ 30 ngày và 30 GB mặc định, bảo vệ việc chưa xong. |
| Q42 | Một tốc độ hậu kỳ bằng FFmpeg. TTS dùng tốc độ gốc của model. |
| Q43 | Ẩn giới hạn kỹ thuật. Người dùng thấy trạng thái và thời gian chờ khi có cơ sở. |
| Q44 | Dùng khóa theo thứ tự ưu tiên, chỉ chuyển khi hết hạn mức. Không chia tải giữa các khóa. |
| Q45 | Tiếp tục từ phần chưa tổng hợp trong chương, không làm lại phần đã xác minh. |
| Q46 | Kết quả không rõ thì dừng với Để sau hoặc Gửi lại. Mỗi xác nhận chỉ cho phép một lần gửi đúng phần. |
| Q47 | Sách cùng phạm vi hạn mức bị ảnh hưởng sẽ chờ. Sách độc lập tiếp tục. |
| Q48 | Kiểm dữ liệu trả về, định dạng, giải mã, thời lượng, im lặng và kết thúc stream. Giữ kết quả nghi lỗi. |
| Q49 | Chọn chất lượng theo khả năng thực tế. Ưu tiên PCM/WAV, tiếp đến lossless rồi âm thanh nén phù hợp. |
| Q50 | Cân âm lượng, hạn chế clipping, giữ sắc thái và khoảng nghỉ, xử lý cả giọng cục bộ và API. |
| Q51 | Không thêm bước kiểm tra nội dung đọc bằng AI hay nhận dạng lời nói. Kiểm kỹ thuật không chứng minh đúng từng chữ. |
| Q52 | Không gửi ngữ cảnh trước/sau hay ID yêu cầu lân cận để nối ngữ điệu. |
| Q53 | Một giọng có thể dùng lại cảm xúc đã phân tích nếu còn khớp văn bản, không đổi giọng. |
| Q54 | Đổi nhà cung cấp thì tạo lại cả cuốn, giữ tệp thành phẩm cũ và bản dịch. |
| Q55 | Tái sử dụng cache hợp lệ khi đổi đầu ra. Đổi model cần tổng hợp lại. Đổi giọng/nội dung chỉ tạo lại phần ảnh hưởng nếu còn đủ dữ liệu. |
| Q56 | Tác vụ hiển thị sách, nguồn, model, chương, ký tự, tiến độ và thời gian dự kiến khi đủ dữ liệu. Chi tiết kỹ thuật nằm trong Chi tiết lỗi. |
| Q57 | Loại dịch vụ trung gian khỏi phạm vi. |
| Q58 | Không có bộ tạo kết nối tùy ý, không nhập cấu hình adapter JSON. |
| Q59 | Áp dụng Q72. |
| Q60 | Không xuất hoặc nhập cấu hình kết nối. |
| Q61 | Chỉ sử dụng giọng đã có trên dịch vụ. Không upload, clone hoặc thiết kế giọng qua API. Giữ nghiệp vụ giọng cục bộ. |
| Q62 | Gỡ khỏi thư viện chỉ bỏ lựa chọn trên máy. Giữ tham chiếu dự án cũ. |
| Q63 | Xóa kết nối có xác nhận số giọng và dự án bị ảnh hưởng. Xóa khóa riêng, giữ tệp, cache và tham chiếu. Cho liên kết lại sau xác minh. |
| Q64 | Chỉ hiện Voice ID và nút sao chép ở chi tiết hồ sơ, trừ lúc nhập giọng thủ công. |
| Q65 | Giữ năm mục điều hướng. Không dashboard TTS. |
| Q66 | Bấm Tạo Audio là chạy. Không xác nhận phí hoặc gửi sách thường lệ. Xác nhận gửi lại theo Q46. |
| Q67 | Khi bật tự tạo Audio trong Dịch truyện, điền nguồn gần nhất và cho đổi trước khi dịch. Lọc giọng theo ngôn ngữ đích. |
| Q68 | Một nguồn cho toàn lô. Sách không tương thích sang Cần xử lý. |
| Q69 | Sao chép lỗi theo danh sách trường cho phép, không khóa, header, truyện, audio hay đường dẫn cá nhân. |
| Q70 | Giữ thiết kế bản 42, sắp xếp lại phần liên quan. |
| Q71 | Bốn dịch vụ chính thức và máy chủ tự triển khai tương thích OpenAI. |
| Q72 | Thêm từng API key. Không dán nhiều dòng hoặc nhập TXT. |
| Q73 | Dịch vụ chính thức có nhà cung cấp, tên kết nối, một khóa. Máy chủ riêng thêm Base URL và khóa tùy chọn. Tự kiểm tra, chọn model, đồng bộ giọng và mở Khám phá. Không tổng hợp thử khi lưu. |
| Q74 | Khóa dự phòng phải có quyền dùng đúng model và toàn bộ giọng của cuốn. Không tự thay giọng hoặc phân vai lại. |
| Q75 | Gộp danh mục các khóa, khử trùng theo định danh an toàn, giữ ánh xạ quyền riêng cho từng khóa. |
| Q76 | Mặc định cân bằng chất lượng, tốc độ và khả năng đọc dài. Cho đổi trong nâng cao. |
| Q77 | Người kể mặc định AI tự chọn, cho chọn trước. Ngôi thứ nhất dùng giọng nhân vật kể trong cảnh. |
| Q78 | TTS và LLM độc lập. Kiểm đúng dịch vụ cần cho hành trình. |
| Q79 | API TTS không yêu cầu Python, GPU, CUDA, model hoặc giọng cục bộ. |
| Q80 | Đóng gói FFmpeg và FFprobe cho Windows x64, kiểm nguồn, hash, codec và giấy phép. |
