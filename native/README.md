# Noveloud 47 · Từ EPUB đến sách nói

**0.1.0-alpha.47 · Windows x64 · Bản thử nội bộ chưa ký số.** Dùng bản sao thư viện để đánh giá. Xem [nghiệm thu](ACCEPTANCE.md) và [quyết định sản phẩm](../docs/noveloud-40/01-san-pham.md).

**Theo dõi tải model**. Thanh tiến độ nằm trên nút Dừng và hiển thị dung lượng đã tải, tổng dung lượng cùng phần trăm của lượt tải hiện tại. Tệp model, công cụ uv và hai gói PyTorch CUDA có bộ đếm riêng. Khi cài môi trường Python, giải nén hoặc kiểm tra giọng, cửa sổ hiển thị tên bước đang chạy. Mốc 100% đánh dấu tải xong. Hãy chờ thông báo cài xong trước khi dùng model.

**Nhật ký tạo Audio** hiện khi bắt đầu và có thể thu gọn. Mở **Tác vụ** để xem lại 120 dòng gần nhất trong phiên. Dòng mới nhất ở trên cùng. Cột thời gian tính từ lúc bắt đầu ghi nhật ký trong phiên. Nhật ký ghi tên sách, thiết bị hoặc API, chương và đoạn đang xử lý, chương đã lưu hoặc dùng lại, trạng thái ghép tệp và kết quả. Nhật ký chỉ nằm trong bộ nhớ.

**Bổ sung CUDA cho OmniVoice**. Sau khi cập nhật, chọn **Xem cài đặt Audio** trên màn hình cuối của Setup hoặc mở **Cài đặt → Audio → Quản lý model**. Chọn **NVIDIA GPU (CUDA)** dưới OmniVoice rồi bấm **Tải và cài đặt**. Trên máy tương thích, trình cài chọn sẵn tùy chọn này khi cài mới OmniVoice hoặc khi mở từ Setup với bản CPU có sẵn. Có thể bỏ chọn để chỉ dùng CPU. Không có lượt tải model nào khi chỉ cập nhật ứng dụng.

Gói bổ sung tải tối đa khoảng 3,67 GB nếu bộ nhớ đệm trống. Cài mới model và cả hai môi trường cần tải khoảng 7,2 GB khi dùng lại các gói chung. Trên máy thử, tổng dung lượng sau khi cài là 13,34 GB, gồm cả Python và công cụ, đã loại trừ tệp trùng qua liên kết cứng. Nên để trống ít nhất 13 GB khi cài CUDA, ngoài phần cần cho model và CPU, để chứa tệp tải tạm và thư viện đã giải nén. Trình cài thử tạo giọng và đọc một câu mẫu trong thư mục tạm trước khi kích hoạt CUDA. Nếu gặp lỗi, CPU vẫn dùng được. Chế độ **Tự động** chọn CUDA cho tác vụ OmniVoice mới sau khi cài thành công. Tác vụ cũ giữ thiết bị đã lưu.

**OmniVoice** dùng chung thư viện `voices` trong thư mục dữ liệu cho nghe thử, phân vai và tạo Audio. Nếu tác vụ cũ báo thiếu giọng tiếng Việt dù đã có hồ sơ phù hợp, hãy mở **Tác vụ → Tiếp tục** sau khi cập nhật. Các tác vụ đã lưu tên **OmniVoice · Native** vẫn dùng được giọng đã chọn.

Khi đổi định dạng trong **Tạo Audio**, thư mục xuất của cuốn sách được giữ nguyên. Nếu chưa chọn thư mục riêng, ứng dụng dùng thư mục mặc định trong **Cài đặt → Audio**. Mặc định ban đầu là thư mục `Audiobooks` trong thư mục dữ liệu Noveloud.

## Dùng giọng API

Trong **Cài đặt → API → Giọng đọc TTS**, thêm kết nối ElevenLabs, MiniMax, OpenAI, Gemini hoặc máy chủ tương thích OpenAI tự triển khai. Với máy chủ riêng, điền Base URL và khóa nếu cần. Chọn giọng trong **Khám phá giọng** rồi thêm vào thư viện. Nếu máy chủ không có danh mục, bạn có thể nhập Voice ID, CSV hoặc JSON. Kiểm tra ngôn ngữ trong hồ sơ để giọng xuất hiện đúng sách.

Kết nối và đồng bộ chỉ đọc thông tin dịch vụ. **Tạo Audio**, tạo mẫu nghe thử và tự động đọc sau dịch có thể gửi văn bản đến dịch vụ và phát sinh phí. Nếu mất phản hồi, hãy xem yêu cầu trước khi chọn **Gửi lại**. Khi đã nhận được mã tác vụ MiniMax, chọn **Tiếp tục** để tải kết quả. Xem [phạm vi và giới hạn kiểm thử](../docs/noveloud-43/README.md).

Ứng dụng lọc giọng theo ngôn ngữ văn bản. Trong **Tạo Audio** bạn vẫn có thể chọn giọng tương thích riêng cho sách. Khi nhập nhiều EPUB, mỗi cuốn có thể dùng ngôn ngữ riêng theo metadata. Khi xóa sách, đọc cảnh báo trước khi xác nhận. Các tác vụ chưa hoàn thành của sách cũng sẽ bị hủy. Cần dừng tác vụ đang chạy trước khi xóa.

**Tạo Audio → Nhiều giọng → Quản lý thư viện giọng** mở danh sách hồ sơ và **Quay lại** đưa bạn về sách đang làm. Dùng con lăn, thanh cuộn, Home, End, Page Up hoặc Page Down để xem các giọng ngoài khung. Nút quản lý model nằm trong **Cài đặt → Audio**.

## Bắt đầu

1. Cài ứng dụng. Mở **Cài đặt → Audio** để kiểm tra model, hồ sơ giọng và thiết bị. Gói nội bộ kèm FFmpeg và FFprobe. Model TTS cục bộ dùng Python riêng. Giao diện Slint và thư viện SQLite chạy trực tiếp trên Windows.
2. Ở **Tạo Audio**, thả EPUB hoặc chọn tệp. Bấm **Chọn chương** để chọn riêng từng chương. Nếu có nhiều sách, dùng **Trước** và **Tiếp** để chuyển sách. Mỗi cuốn cần ít nhất một chương. Bấm **Áp dụng**, rồi kiểm tra ngôn ngữ, giọng và thư mục kết quả. Một giọng API chạy trực tiếp từ Rust, không cần model cục bộ, Python hoặc GPU. M4B giữ mục lục cho toàn cuốn. Có thể chọn một MP3 hoặc tách MP3 đánh số theo chương. Tệp trùng tên được cấp tên mới.
3. **Nhiều giọng** cần kết nối phân tích nhân vật và chọn giọng. Cấu hình trong **Cài đặt → API**. Nút **Tạo Audio** khởi chạy phân tích. Khi thiếu giọng, mở tác vụ để xem vai cần bổ sung. Mẫu cảm xúc dùng chung hồ sơ với mẫu bình thường.
4. Trong **Dịch truyện**, chọn EPUB, ngôn ngữ, chương, phong cách và thuật ngữ. **Bắt đầu dịch** gửi các chương đã chọn đến API. Chương bỏ chọn giữ nội dung gốc trong EPUB xuất và được bỏ qua khi tự động tạo Audio. Có thể kiểm tra, sửa và lưu từng đoạn trước khi xuất EPUB hoặc tạo Audio từ bản dịch.
5. **Tác vụ** lưu tiến độ. Khi đang tạo Audio, phân vai hoặc dịch, kể cả khi tạm dừng, bạn có thể bấm **Thêm EPUB** ở đây hoặc kéo tệp vào danh sách. Kiểm tra thiết lập kế thừa từ tác vụ hiện tại, chọn chương cho từng sách rồi bấm **Thêm vào hàng đợi**. Thao tác này giữ nguyên trạng thái tạm dừng. Các sách mới có thể dùng API và phát sinh chi phí khi đến lượt chạy. Nếu kết quả yêu cầu AI chưa rõ, kiểm tra nhà cung cấp trước khi chọn gửi lại. Một lần gửi thêm có thể tiêu tốn token. Khóa API đã lưu nằm trong Windows Credential Manager.
6. **Thư viện** quản lý dự án đã lưu. Nhấp phải hoặc nhấn Shift+F10 để mở lệnh cho sách. Sao lưu trước khi thử các thao tác xóa và nâng cấp. Chọn giữ dữ liệu khi gỡ để dùng lại trên máy.

## Giữ giọng qua các tập

- **Tập 1 đã có trong Thư viện**. Nhấp phải vào đúng bản đã phân tích và chọn **Bộ truyện → Tạo bộ truyện mới**. Đặt tên bộ, nhập số tập rồi bấm **Tạo bộ truyện**. Studio đọc danh sách nhân vật và phân vai đã lưu trên máy. Nếu có nhiều bản cùng tên, chọn bản có phân vai muốn giữ. Tệp Audio riêng lẻ không chứa đủ thông tin để khôi phục vai.
- **Thêm tập 2**. Mở **Thư viện → Bộ truyện**, chọn tên bộ rồi bấm **Thêm tập**. Chọn một hoặc nhiều EPUB. Kiểm tra thứ tự tệp, số tập bắt đầu và các mục kế thừa rồi bấm **Lưu tập**. Các tập được đánh số liên tiếp và có bản sao EPUB trong thư mục dữ liệu `SeriesSources`. Với các tập đã liên kết từ bản cũ, ứng dụng tìm lại EPUB theo tên tệp cùng thư mục nguồn của bộ và kiểm tra nội dung. Nếu tệp đã di chuyển, bấm **Tìm lại EPUB** để chọn đúng bản gốc.
- **Xem và xử lý từng tập**. Thư viện hiển thị tổng số tập, tổng số chương và trạng thái từng tập. **Sách đã lưu** liệt kê riêng các dự án đã có. Bấm **Đổi tên bộ** nếu tên bộ còn chứa số tập. Lưu tập chưa khởi chạy tác vụ. Chọn **Tạo Audio** hoặc **Dịch truyện** ở dòng của tập cần xử lý, chọn chương rồi kiểm tra thiết lập. Để kế thừa giọng, chọn **Nhiều giọng**, đúng ngôn ngữ và bộ đọc.
- **Thêm từ màn hình khác**. Dùng **Bộ truyện** ở trang Tạo Audio, Dịch truyện hoặc trong cửa sổ **Thêm EPUB** khi tác vụ đang chạy. Chọn **Sách độc lập** để tách một tập khi không còn tác vụ đang chờ hoặc đang chạy cho tập đó.
- **Kiểm tra vai**. Mở **Thư viện → Bộ truyện → Nhân vật và giọng**, chọn tập. Trong **Nhân vật**, sửa tên, biệt danh cách nhau bằng dấu phẩy, giọng và trạng thái khóa. Khi gộp, giọng của hồ sơ đích được ưu tiên. Khi tách, nhập tên mới trước khi bấm **Tách nhân vật**. Giọng chỉ được kế thừa trong cùng bộ đọc và ngôn ngữ. Nghe thử tại đây dùng WAV cục bộ OmniVoice.
- **Nhận diện nhân vật tự động**. Khi phân vai nhiều giọng, Noveloud giữ các vai đã nhận diện và ưu tiên hồ sơ có tên hoặc biệt danh trùng khớp duy nhất. Mỗi hồ sơ chỉ được dùng cho một vai trong cùng tập. Nếu còn nhiều khả năng hoặc chỉ có tên gần giống, AI phân tích so sánh tên, biệt danh, giới tính và mô tả nhân vật. Bước này có thể tốn token. Khi không còn ứng viên phù hợp hoặc AI không xác định được, Noveloud tạo hồ sơ riêng và tiếp tục phân vai. Với tác vụ cũ đang chờ đối chiếu, bấm **Tiếp tục** để dùng lại kịch bản đã lưu. Bạn vẫn có thể sửa hồ sơ và giọng trong Thư viện.
- **Đổi giọng**. Chọn phạm vi từ tập này trở đi, chỉ tập này hoặc cả bộ. Chọn **Tạo lại Audio bị ảnh hưởng** nếu muốn xếp bản xuất mới cho các tập có dự án và cấu hình phù hợp. Tệp đã xuất được giữ nguyên. Bộ nhớ đệm có thể tái sử dụng phần âm thanh không đổi. TTS qua API có thể phát sinh phí khi phải tổng hợp lại.
- **Dịch truyện**. Chọn bộ trước khi bắt đầu dịch. Các tập có thể dùng thuật ngữ và cách xưng hô của các tập trước cùng ngôn ngữ đích. Một tác vụ đã bắt đầu giữ nguyên dữ liệu kế thừa khi tiếp tục. Chọn **Thuật ngữ** trong danh sách tập để xem dữ liệu đã lưu.

Hồ sơ được lưu trong `series.sqlite3` tại thư mục dữ liệu. Hàng đợi giữ từng tập riêng. Sau khi phân vai thành công, bước tạo Audio được xếp riêng để có thể chạy trong lúc AI xử lý tập sau. Lỗi tổng hợp giọng không chặn phân vai các tập sau. Chế độ nhiều giọng vẫn cần phân tích nội dung mới của từng tập.

## Tài liệu các bản 38–39

Các mục dưới đây ghi lại quy trình phát triển và thao tác của các bản cũ. Với bản 40, dùng hướng dẫn bên trên cho điều hướng, lệnh API, cài đặt model và xuất tệp.

## Nâng cấp lên Noveloud

Bản 24 đổi tên ứng dụng và tệp khởi chạy thành `Noveloud.exe`. Khi cài đè lên bản 20–23 ở cùng thư mục, Setup kiểm tra SHA-256 trước khi dọn tệp Studio cũ. Lối tắt cũ chỉ được dọn khi khớp đích và tham số. Bản tự biên dịch và lối tắt đã đổi đích được giữ lại.

Noveloud dùng lại vị trí dữ liệu, thư viện và model hiện có. Một số thư mục vẫn mang tên `StoryAudiobook` để tương thích với các bản trước.

## Chọn nơi lưu sách và model

Setup chỉ hỏi một thư mục gốc. Mặc định là `%LOCALAPPDATA%\Programs\Noveloud`. Nếu muốn lưu trên ổ D, chọn `D:\Noveloud`. Bản cài mới tạo cấu trúc sau.

```text
D:\Noveloud\
├── App\
│   ├── Noveloud.exe
│   ├── reader-mcp.exe
│   └── Maintenance\
├── Data\
│   ├── Books\
│   ├── recordings\
│   ├── voices\
│   ├── casting\
│   ├── preferences.json
│   └── TTS\v1\models\
└── Uninstall.lnk
```

Chọn thư mục trống trên ổ cục bộ hoặc thư mục Noveloud đã dùng. Đường dẫn gốc tối đa 145 đơn vị UTF-16 để dành chỗ cho `\Data`. Các thư mục sách, giọng và model được tạo khi cần. Khi cài lại, chọn thư mục gốc, ví dụ `D:\Noveloud`. Setup nhận diện `Data` và giữ nguyên sách, bản ghi cùng model đã lưu. Nếu sửa chữa bản 24 trở về trước tại cùng vị trí, Setup dùng lại các đường dẫn cũ.

Studio đặt sách trong `Books`, giọng tự tạo trong `voices` và các model trong `TTS\v1\models`. Cài đặt, bản ghi và lịch sử AI cùng nằm trong thư mục dữ liệu. Bản portable và trình cài thêm model dùng chung lựa chọn của tài khoản Windows. Giữ tệp `.storyaudiobook-data-v1` để ứng dụng nhận ra thư mục. Nếu ổ đĩa tạm thời mất kết nối, hãy kết nối lại trước khi mở Studio.

**Cập nhật tại chỗ.** Khi Windows còn đăng ký Noveloud, Setup giữ nguyên vị trí đã cài và mở màn hình cập nhật theo ngôn ngữ đã chọn. Bấm **Cập nhật ngay** để chỉ thay tệp ứng dụng. Chọn **Tùy chọn nâng cao** nếu muốn cài hoặc sửa thêm model. Cùng phiên bản sẽ mở màn hình bảo trì. Setup chặn hạ cấp và đường dẫn cài khác. Khi chỉ còn dữ liệu sau khi gỡ, chọn **Dùng dữ liệu có sẵn** hoặc xác nhận dùng thư viện riêng ở vị trí khác. Setup không tự di chuyển sách và model. Kho TTS trước bản 23 vẫn ở nguyên chỗ. Khi chưa có lựa chọn đã lưu, Studio tiếp tục dùng kho giọng cũ nếu có. Sau khi chọn thư mục ở bước cài, các model được chọn sẽ được cài vào kho mới. Không chạy lại tác vụ AI đã trả phí trong thư mục trống.

## Gỡ cài đặt

Đóng Studio và cửa sổ cài model. Mở **Uninstall** trong thư mục cài đặt, **Uninstall Noveloud** ở Start hoặc **Gỡ cài đặt** trong Windows Settings. Để cập nhật từ bản 20 trở về trước, chạy Setup 26, chọn ngôn ngữ và cài vào đúng thư mục cũ. Khi cài sửa chữa im lặng, lựa chọn đã lưu được giữ nguyên.

- **Chỉ gỡ ứng dụng** là mặc định, kể cả khi gỡ im lặng. Các model đã tải vẫn dùng được với bản portable và lần cài sau.
- **Gỡ ứng dụng và xóa model TTS** cần đánh dấu xác nhận xóa vĩnh viễn. Các bộ đọc CPU và CUDA do Native quản lý, môi trường Python riêng và bộ nhớ đệm TTS dùng chung với bản portable sẽ bị xóa. Muốn dùng lại cần tải lại.

Cả hai lựa chọn đều giữ sách, bản ghi, giọng tự tạo và cài đặt Studio. Thư mục chính chỉ hiện một mục **Uninstall** theo thiết lập mặc định của Explorer. Bản cài mới lưu các tệp hỗ trợ trong `App\Maintenance`. Khi nâng cấp, các tệp `uninsNNN.exe` và `uninsNNN.dat` cũ được ẩn tại chỗ để giữ nhật ký. Đừng xóa thủ công các tệp này. ZIP portable không tạo trình gỡ.

## Thử nhanh

Khi cài mới, bộ cài mở bằng tiếng Anh. Trong **Language**, giữ **English** hoặc chọn một trong 13 ngôn ngữ khác, rồi bấm **Continue**. Studio dùng ngôn ngữ của bộ cài nếu bạn chưa lưu lựa chọn riêng. Cửa sổ cài model mở từ Studio dùng ngôn ngữ đang hiển thị. Bước chọn thư mục bật sẵn **Tạo lối tắt Noveloud trên Desktop**. Bạn có thể bỏ chọn tại đây hoặc đổi lại ở bước **Xác nhận cài đặt**. Lối tắt mở trực tiếp Studio. Có thể tiếp tục với 0 model để cài riêng ứng dụng. Nếu chọn bộ đọc CPU, kiểm tra dung lượng tải rồi nhấn **Cài đặt**. Setup hiển thị tiến độ cho từng model ngay trong cửa sổ này. Khi có tổng dung lượng, bạn sẽ thấy số MB và phần trăm tải tệp của model đang cài. Các bước chuẩn bị Python, giải nén và kiểm tra giọng hiển thị tên bước. Có thể bổ sung hoặc thử lại trong **Cài đặt → Audio → Quản lý model**. Bước 1 bên dưới dành cho bản portable.

1. Giải nén toàn bộ gói portable vào thư mục mới rồi mở `Noveloud.exe`. Máy phát triển có thể chạy thẳng EXE trong `target/release/`. [Hướng dẫn đóng gói](packaging/README.md) có quy trình kiểm tra ZIP, bộ cài và cập nhật.
2. Chọn **Mở sách mẫu** trên trang bắt đầu hoặc **Nhập sách → Thêm vào thư viện → Tạo sách mẫu** rồi nhấn **Phát**. Giao diện tiếng Việt dùng mẫu tiếng Việt. Các giao diện khác dùng mẫu tiếng Anh. Mỗi mẫu đã có bản ghi eSpeak NG. Có thể lưu vị trí và quay lại bằng dấu trang.
3. Bấm **Mở sách của tôi** trên trang bắt đầu hoặc chọn **Nhập sách → Tệp sách** để mở một hoặc nhiều tệp EPUB, TXT, RTF, PDF, MOBI 6, DOCX, ODT, FB2, HTML, XHTML, ZIP, CBZ hoặc ảnh. Bạn cũng có thể chọn **Dán văn bản**. Chọn **Thêm vào thư viện** để Studio giữ bản sao nguồn và bìa EPUB nếu có. Chọn ngôn ngữ nguồn và bản đọc rồi nhập. Thao tác này hoàn toàn cục bộ. Với PDF quét ảnh, bật **OCR tất cả trang PDF**. Studio từ chối tệp mã hóa hoặc cấu trúc chưa hỗ trợ.
4. **Mở thư viện** mở `Books` trong thư mục dữ liệu đã chọn. Dùng **Cài đặt** để lưu ngôn ngữ, kiểu đọc, cấu hình xuất và xem thông tin CPU/GPU, dung lượng, bộ đọc có sẵn.

**Đổi ngôn ngữ giao diện** bằng nút mã ngôn ngữ trên thanh điều hướng, mục **Ngôn ngữ giao diện** trong **Cài đặt** hoặc trang hướng dẫn ban đầu. Có thể chọn tiếng Anh, Việt, Trung giản thể, Nhật, Hàn, Pháp, Đức, Tây Ban Nha, Ý, Bồ Đào Nha, Nga, Hindi, Thái và Indonesia. Chọn **Cài đặt → Lưu tùy chọn** để giữ lựa chọn khi mở lại. Các thiết lập tiếng Việt và tiếng Anh đã lưu từ bản cũ vẫn được giữ. Ngôn ngữ của sách, bản dịch và giọng đọc được chọn riêng.

Di chuột lên biểu tượng ⓘ để xem hướng dẫn. Bạn cũng có thể bấm vào biểu tượng hoặc dùng Tab rồi Enter hay Space. Nhấn Esc để đóng tooltip.

Bản portable vẫn lưu dữ liệu trong tài khoản Windows. Giữ riêng thư mục chứa sách và thư mục ứng dụng. Hai bản ghi mẫu có thể phát ngay. Xuất audio cần FFmpeg và FFprobe cài riêng. Bản FFmpeg cần có libmp3lame cho MP3 và libvorbis cho OGG hoặc WebM.

### Giao diện Sakuga

Trong **Biên tập**, ở chiều rộng từ 1.230 px logic, khi mở sách theo đoạn và hiện thư viện, Studio chia thành bốn cột gồm thanh điều hướng, thư viện, nội dung đọc và giọng đọc của chương. Từ chiều cao 640 px, hàng phím tắt giúp mở trang phân tích, phân vai, tạo audio và ghép MP3 có sẵn. Mở trang phân tích vẫn yêu cầu chọn nguồn và xác nhận phí trước khi gửi. Các lối tắt xuất tệp chỉ mở cấu hình. Cửa sổ hẹp và chế độ đọc liền mạch dành thêm chỗ cho văn bản.

Bấm ô chọn hoặc dùng Enter, Space hay mũi tên lên/xuống để mở danh sách. Nếu có hơn tám mục, gõ một phần tên để lọc. Tìm kiếm giữ dấu tiếng Việt và nhận các cách gõ Unicode tương đương. Dùng mũi tên để di chuyển, Enter để chọn và Esc để hủy. Các thao tác di chuyển chưa thay đổi sách, bản đọc hay giọng.

Tại cột **Giọng đọc**, chọn bộ đọc rồi bấm **Lấy giọng**. Studio nạp các giọng tương thích trên máy và mở phân vai đã lưu nếu bản nháp còn trống. Chọn giọng riêng dưới tên từng nhân vật. **Mặc định** bỏ lựa chọn riêng cho đúng vai đó. **Lưu vai** ghi phân vai vào kho Native theo sách, bản đọc và bộ đọc. Lưu trước khi chuyển sách, bản đọc hoặc bộ đọc. Nút **Phân vai…** mở cùng bản nháp trong trang Sản xuất, nơi có thể khóa, mở khóa hoặc nạp lại bản đã lưu. Nếu phiên khác vừa thay đổi phân vai, thao tác lưu bị chặn. Sao chép các dòng muốn giữ rồi dùng **Mở phân vai** trước khi nhập lại các thay đổi.

Bấm hoặc kéo trên dạng sóng để tua khi thả chuột. Dùng Tab để chọn thanh tua. Mũi tên trái và phải dịch chuyển 1% thời lượng. Home và End đi đến hai đầu bản ghi.

Trong **Cài đặt**, bật **Giảm chuyển động** rồi **Lưu tùy chọn** để áp dụng cho những lần mở Studio và cửa sổ cài model tiếp theo. Nếu Windows đã tắt hiệu ứng chuyển động khi khởi động cửa sổ, Studio tự động tắt hiệu ứng Sakuga. Các nút, ô chọn và thanh tua vẫn hoạt động.

### Hồ sơ nhân vật

Khi sách có nhân vật, chọn biểu tượng **Nhân vật** trên thanh bên trái của Reader. Chọn một người để xem tên, bí danh, giới tính, đặc điểm, số đoạn và số chương có gắn nhân vật trong phạm vi đã chọn. Thư viện ngoài và Lighthouse chỉ cho xem hồ sơ. Sách nhập cục bộ chưa có kết quả phân tích thường chưa có nhân vật.

Ở phiên bản đầu tiên của sách đã phân tích bằng Native trong thư mục riêng `Books`, sửa hồ sơ rồi bấm **Lưu hồ sơ**. Mỗi bí danh nằm trên một dòng. Chọn **Bỏ sửa** để bỏ bản nháp. Khi cửa sổ khác đã sửa danh sách, hãy sao chép các thay đổi cần giữ, bấm **Bỏ sửa** rồi **Tải lại** trước khi nhập lại. Studio chặn chuyển nhân vật hoặc đóng cửa sổ khi còn thay đổi chưa lưu.

Mỗi thay đổi tạo một bản sao SQLite trong `.native-backups/` của sách. Đổi tên giữ ID và thêm tên trước đó vào bí danh nếu khác sau khi chuẩn hóa chữ hoa, chữ thường. Tên mới xuất hiện tại Reader và cột Giọng đọc. Nếu nhập phân vai thủ công trong Sản xuất, dùng **Khóa vai** ghi trong hồ sơ. Khóa này giữ nguyên qua các lần đổi tên. Sửa hồ sơ không dịch lại văn bản, tạo lại audio hay gọi AI. Sách tạo từ lần chạy AI khác có hồ sơ riêng.

Để gộp hai hồ sơ, mở hồ sơ cần chuyển, chọn **Gộp…** và chọn nhân vật đích trong **Giữ hồ sơ**. Kiểm tra hai tên trước khi xác nhận. Studio giữ ID, tên và khóa vai của nhân vật đích, chuyển tên cũ thành bí danh, cập nhật người nói, người nghe và người kể. Bản dịch tay được giữ, bản dịch máy liên quan chuyển sang cần duyệt. Thao tác này không có nút hoàn tác. Khi giọng hai vai khác nhau hoặc có quy tắc xưng hô hay checkpoint Python phụ thuộc, Studio dừng trước khi gộp. Với phân vai Native, nếu đã gán riêng cho người chuyển đi, hãy gán cùng giọng cho người giữ lại trước khi gộp.

### Xưng hô trong bản dịch

Mở một câu thoại có nhân vật nói, chọn tên vai rồi **Xưng hô**. Kiểm tra chiều mũi tên. Ví dụ quy tắc Nora → Oliver dùng “em” và “anh” chỉ áp dụng khi Nora nói với Oliver. Để đổi người nói hoặc người nghe, lưu thay đổi vai trước rồi mở lại đoạn.

Chọn **Cảnh**, **Từ đây trở đi** hoặc **Mặc định**. Với **Cảnh**, chọn đoạn đầu và đoạn cuối. Nếu có nhiều quy tắc đã duyệt cùng áp dụng, Studio ưu tiên cảnh hẹp nhất, sau đó đến mốc gần nhất và cuối cùng là mặc định. Nhập từ xưng, từ gọi hoặc cả hai. Bỏ chọn **Đã duyệt** để giữ bản đề xuất chưa áp dụng. Muốn gỡ đúng một quy tắc, chọn phạm vi đã lưu, đánh dấu **Xóa quy tắc này** rồi **Lưu**. Studio sao lưu trước khi ghi và chỉ yêu cầu duyệt lại những câu dịch máy có cách xưng hô thay đổi. Bản sửa tay được giữ nguyên. Quy tắc nằm trong sách hiện tại. Khi dịch lại, bạn có thể cấp quyền gửi từ xưng và từ gọi trong mục **Phân tích và dịch**.

### Vai đọc và khoảng nghỉ

Ở sách đã phân tích đủ điều kiện chỉnh sửa, bấm tên vai trên thẻ đoạn. Với lời thoại, chọn người nói, người nghe và cảm xúc. Dùng **Tự nói** khi người nghe chính là người nói. Với lời kể, chọn nhân vật kể ở ngôi thứ nhất hoặc **Ngôi thứ ba**. Chọn **Cả chương** để áp dụng cho lời kể và độc thoại nội tâm trong chương. Các đoạn đã chốt thủ công và lời thoại được giữ nguyên. Bấm **Lưu** hoặc Ctrl+S để ghi. **Bỏ sửa** hủy bản nháp. Đổi vai và người nghe có thể khiến bản dịch máy cần duyệt trước khi xuất lại.

**Nghỉ sau đoạn** và **Nghỉ trong đoạn** chỉ tác động đến bản đọc đang chọn. Dấu ▸ cho biết vị trí có thể chỉnh nhịp giữa hai cụm lời đọc. Studio hiển thị cả vị trí đang để tự động và khoảng nghỉ đã lưu. Chọn **Tự động** để bỏ tùy chỉnh tại đó. Studio tự tính nhịp giữa các câu, khi đổi người nói và khi xuống đoạn. **Ngắn hơn** giảm 180 ms, **Dài hơn** tăng 250 ms. Mức tối thiểu trong Sản xuất vẫn áp dụng. Khi tạo audio mới, OmniVoice dùng mẫu cảm xúc tương ứng cho lời thoại, sau đó thử mẫu trung tính hoặc giọng nền nếu thiếu. Thẻ SML chỉ định cảm xúc vẫn được ưu tiên. Không tự tạo giọng mới hay phát sinh yêu cầu AI khi lưu.

Khi **Tạo Audio** bằng giọng cục bộ, **Nghỉ giữa đoạn** đặt thời gian nghỉ tại dòng trống giữa hai đoạn văn. Trong đoạn, Studio dùng mốc 280 ms giữa câu, 320 ms khi đổi người nói và 160 ms ở chỗ ngắt mệnh đề. Chỗ chia kỹ thuật giữa câu không tự thêm thời gian nghỉ. Khoảng lặng có sẵn trong giọng cũng được tính vào các mốc này. Thẻ nghỉ SML không cộng thêm mức nghỉ giữa đoạn. Mục **Nghỉ tối thiểu** của trình biên tập và nhịp của dịch vụ TTS trực tuyến vẫn giữ cách tính cũ.

Với OmniVoice cục bộ, Studio chỉ bỏ phần đệm có mẫu PCM bằng 0 ở hai đầu đoạn mới tạo và giữ lại ít nhất 100 ms mỗi phía nếu có đủ khoảng lặng. Đoạn có tiếng nền nhỏ có thể ngắt lâu hơn. Phần ngắt bên trong một lượt đọc được giữ nguyên. Lần đầu xuất lại sau cập nhật có thể phải tạo lại âm thanh OmniVoice vì bộ nhớ đệm dùng phiên bản mới. Tốc độ phát vẫn theo giá trị bạn chọn.

Trên thẻ có mốc thời gian, bấm **▶** để nghe riêng đoạn đó từ bản ghi MP3 của chương. Bấm mốc thời gian để nghe tiếp từ đầu đoạn. Một đoạn có thể gồm nhiều phần âm thanh liên tiếp.

### Chọn bộ đọc TTS

Bộ cài EXE cho phép bỏ qua model hoặc chọn nhiều mục. Model hợp lệ được đánh dấu đã cài và loại khỏi phần cần tải. Số MB là dự toán cho model và môi trường chạy, có thể thay đổi khi tải tiếp hoặc dùng lại bộ nhớ đệm. Bấm **Cài đặt** để cài Studio và các bộ đọc đã chọn. Chỉ cần mạng nếu phải tải thêm tệp. Nếu chỉ cần tiếng Việt, chọn **VieNeu v3 Turbo**. **eSpeak NG** là lựa chọn nhẹ để thử các ngôn ngữ khác.

Nếu từng gặp “Could not install OmniVoice (Python)” ở bản 14a, đóng cửa sổ TTS và hoàn tất hoặc đóng Setup cũ. Chạy bộ cài 23 vào đúng thư mục cũ và chọn lại OmniVoice. Có thể dùng ngay bản portable 23 bằng cách giải nén vào thư mục mới rồi mở **Cài đặt → Cài thêm model TTS**. Trình cài sẽ kiểm tra và dùng lại Python riêng hợp lệ đã tải. Không cần sửa PATH, cài Python hệ thống hay chạy với quyền quản trị.

Để cài thêm model, mở **Cài đặt → Audio → Quản lý model** trong Studio hoặc **Noveloud - TTS Models** trong Start. Bản ZIP cũng có nút này trong Studio. Nếu bạn bấm **Hủy** khi tải model hoặc quá trình cài model gặp lỗi, chọn **Thử lại** ngay trong Setup hoặc **Cài sau** để dùng Studio trước. Model đã cài hợp lệ được giữ lại. Cửa sổ quản lý model riêng vẫn mở khi bạn chủ động cài thêm từ Studio hoặc Start.

**Sau khi nâng cấp Studio**, các bộ đọc đã cài có thể hiện **Sửa môi trường** vì dùng chung tệp worker cũ. Mở **Cài đặt → Audio → Quản lý model** và bấm **Kiểm tra** để quét lại trên máy, không tải dữ liệu. Chọn các bộ đọc cần sửa. Nếu dùng OmniVoice trên GPU, giữ dấu chọn **NVIDIA GPU (CUDA)** bên dưới OmniVoice. Bỏ chọn nếu chỉ dùng CPU. Bấm **Sửa và cài đặt**. Nếu chỉ cần cập nhật CUDA và OmniVoice CPU đã hiện **Đã cài**, chọn **NVIDIA GPU (CUDA)** rồi bấm **Tải và cài đặt**.

Khi chỉ tệp worker thay đổi, Studio đồng bộ tệp Python và kiểm tra lại trên thiết bị đã chọn. Studio giữ các tệp model và dùng lại các gói CPU, CUDA nếu phiên bản Python, danh sách phiên bản thư viện và các gói đã cài vẫn hợp lệ. Sau lần tải thành công, các gói PyTorch CUDA được giữ trong `TTS/v1/cuda-wheels` và kiểm tra kích thước cùng SHA-256 trước khi dùng lại. Bản cũ có thể chưa có bộ nhớ đệm này. Khi thực sự cần tạo lại môi trường, các gói thiếu hoặc hỏng có thể cần Internet.

Bấm tên model để chọn hoặc bỏ chọn. Rê chuột lên **ⓘ** để xem ngôn ngữ đọc được trong Studio và cấu hình dự trù. Bấm **ⓘ** để xem thêm đặc điểm model gốc, tần số lấy mẫu, khả năng nhân bản giọng và tình trạng cài đặt trong Studio. Có thể dùng Tab để đến nút thông tin, Enter hoặc phím cách để mở và Esc để đóng. Ngôn ngữ của bộ cài độc lập với ngôn ngữ đọc sách.

| Gói CPU | Đọc được trong Noveloud | Tải | RAM ước tính | Ổ trống | GPU tùy chọn |
|---|---|---:|---:|---:|---|
| VieNeu v3 Turbo | Ưu tiên cho sách tiếng Việt, dùng giọng có sẵn | 786 MB | 4–8 GB | 4 GB | 2–4 GB VRAM |
| Kokoro 82M | Sách tiếng Anh (Mỹ, Anh) và Trung phổ thông | 383 MB | 2–4 GB | 2 GB | Không cần |
| OmniVoice | Cả 14 ngôn ngữ. Cần tạo hoặc nhập giọng phù hợp | 3,71 GB | 8–16 GB | 12 GB | Nên có 6–8 GB VRAM hoặc hơn |
| eSpeak NG | Dự phòng cho máy yếu. Đọc 13 ngôn ngữ ngoài tiếng Việt, giọng máy | 16 MB | 512 MB–1 GB | 1 GB | Không cần |
| Supertonic 3 | Đọc nhanh, có sẵn 10 giọng tiếng Anh | 439 MB | 2–4 GB | 2 GB | Không cần |

RAM và VRAM là ước tính thực tế cho từng bộ đọc. Chưa đo ngưỡng tối thiểu. Cần tính thêm bộ nhớ của Windows, ứng dụng chạy cùng lúc, dung lượng sách, bản ghi và bộ nhớ đệm. Trình quản lý model hỗ trợ CPU trên Windows x64 và CUDA 12.8 cho OmniVoice. VieNeu GPU vẫn cần môi trường riêng. OmniVoice có thể chạy chậm trên CPU.

**Model gốc và gói trong Studio**

- [VieNeu v3 Turbo](https://huggingface.co/pnnbao-ump/VieNeu-TTS-v3-Turbo) đọc xen tiếng Việt và tiếng Anh, có nhân bản giọng, âm thanh 48 kHz. Studio dùng giọng Việt có sẵn.
- [Kokoro](https://huggingface.co/hexgrad/Kokoro-82M/blob/main/VOICES.md) có giọng Anh, Trung, Nhật, Pháp, Tây Ban Nha, Hindi, Ý và Bồ Đào Nha (Brazil). Âm thanh 24 kHz. Gói cài hỗ trợ ba nhóm giọng trong bảng.
- [OmniVoice](https://huggingface.co/k2-fsa/OmniVoice) hỗ trợ hơn 600 ngôn ngữ và nhân bản giọng ở 24 kHz. Studio mở cả 14 ngôn ngữ của ứng dụng. Chỉ dùng mẫu giọng được phép sử dụng. [Bài báo](https://arxiv.org/html/2604.00688v1) ghi quy mô 0,8 tỉ tham số cho mô hình nghiên cứu.
- [eSpeak NG](https://github.com/espeak-ng/espeak-ng/blob/master/docs/languages.md) hỗ trợ hơn 100 ngôn ngữ và phương ngữ, gồm tiếng Việt Bắc, Trung, Nam. Mặc định 22,05 kHz. Danh sách giọng mà Studio sử dụng chưa có tiếng Việt.
- [Supertonic 3](https://huggingface.co/Supertone/supertonic-3) hỗ trợ 31 ngôn ngữ, gồm tiếng Việt, ở [44,1 kHz](https://huggingface.co/Supertone/supertonic-3/blob/main/onnx/tts.json). Studio chỉ mở giọng tiếng Anh có sẵn.

Tần số trên mô tả nguồn âm của từng bộ đọc. Studio chuẩn hóa âm thanh về 24 kHz khi ghép bản thu.

Cần thêm khoảng 40 MB tải lần đầu cho Python và công cụ dùng chung. Dung lượng lưu trên ổ lớn hơn dung lượng tải vì có dữ liệu giải nén và bộ nhớ đệm. Python riêng cùng các bộ đọc nằm trong `TTS\v1` của thư mục dữ liệu. Trình cài không sửa PATH, không đăng ký Python hệ thống và không tự xóa kho này khi gỡ Studio. Cài im lặng chỉ cài ứng dụng. Các gói CPU dùng được trên máy không có GPU NVIDIA. Với Supertonic, cần ghi rõ âm thanh do máy tạo theo Open RAIL-M.

## Mở bản thử đã build

Nhấp đúp `target/release/story-audiobook-native.exe` để mở Studio. Chọn **Chọn thư mục thư viện…** trong trình đọc để mở thư mục cha chứa các dự án. Nút mũi tên tròn tải lại danh sách.

Có thể truyền một thư mục làm đối số. Ví dụ sau chạy từ `native/` khi đã tạo thư viện mẫu.

```powershell
.\target\release\story-audiobook-native.exe .\target\m2-demo
```

- Chọn sách, lọc chương theo tên chương hoặc tên tập. Số `02.01` chỉ chương đầu tiên được đưa vào bản đọc của tập 2.
- Chọn ngôn ngữ đã lưu ở góc trên bên phải. Dùng **Hiện nguyên tác** để đối chiếu. **Đọc liền mạch** cho phép chọn và sao chép qua nhiều đoạn. Chế độ chia đoạn hỗ trợ tô sáng và tự cuộn theo audio.
- Bấm **Phát**, bấm vào waveform để tua, hoặc bấm mốc thời gian bên cạnh một đoạn để nghe từ đó. `A−` và `A+` đổi cỡ chữ. Dùng nút mã ngôn ngữ trên thanh điều hướng để đổi ngôn ngữ giao diện.

Khi cửa sổ hẹp hơn 920 px logic, thư viện và vùng đọc dùng chung không gian. Chọn chương để trở lại trang sách. Nút đầu tiên trên thanh dọc mở lại thư viện. Kích thước tối thiểu là 640 × 420 px logic.

| Phím | Thao tác |
|---|---|
| F1 | Mở hướng dẫn phím tắt và thông tin Slint |
| Ctrl+B | Ẩn hoặc hiện thư viện |
| Ctrl+F | Tìm chương hoặc tập, kể cả khi gõ dấu tiếng Việt dưới dạng ký tự tổ hợp |
| Enter trong ô tìm kiếm | Mở chương đầu tiên khớp |
| Esc trong ô tìm kiếm | Xóa bộ lọc và trở lại trang sách |
| Ctrl+PgUp hoặc Ctrl+PgDn | Chương trước hoặc sau trong danh sách đã lọc |
| Ctrl+Space | Phát hoặc tạm dừng khi đang đọc |
| Alt+← hoặc Alt+→ | Lùi hoặc tiến 15 giây |
| Ctrl+−, Ctrl++ hoặc Ctrl+0 | Giảm, tăng hoặc đặt lại cỡ chữ |

## Bắt đầu trong Studio

Lần đầu, kéo tệp vào cửa sổ hoặc bấm **Chọn sách EPUB**. Bạn cũng có thể **Thử sách mẫu** với bản thu ngoại tuyến hoặc **Dán văn bản**. Xem tên tệp và số chương, bấm **Mở sách** rồi chọn **Đọc hoặc nghe**, **Tạo sách nói** hoặc **Dịch sách**. Đọc sách sẽ lưu một bản vào thư viện trên máy. Tệp gốc được giữ nguyên. Bấm tên Noveloud trên thanh tiêu đề để về Trang chủ. Mở lại hướng dẫn từ **Cài đặt → Hướng dẫn ban đầu**.

Trong **Studio**, sau khi chọn bộ đọc và lấy danh sách giọng, bạn có thể tự gán giọng trên máy hoặc chọn **Gợi ý giọng bằng AI** nếu đã cấu hình API. Gợi ý chỉ điền các vai còn trống của chương đang mở. Kiểm tra địa chỉ, tên vai và nhãn giọng trước khi đồng ý trả phí. Kiểm tra bản nháp rồi bấm **Lưu phân vai**. Studio không gửi tệp giọng mẫu hoặc văn bản chương cho yêu cầu gợi ý.

Khi tự phân vai, Studio ưu tiên giọng cùng giới tính với nhân vật và loại các giọng đã biết là khác giới. Studio vẫn giữ giọng bạn chọn thủ công hoặc đã khóa. Trong sách nhiều giọng, lời thoại được đánh dấu **Vai phụ nữ** và **Vai phụ nam** có lựa chọn giọng riêng. Nếu tác vụ cũ báo thiếu một trong hai vai, hãy ghép giọng lại, kiểm tra bản phân vai rồi tạo tác vụ mới. Bản thu đã xuất được giữ nguyên.

## Phân tích và dịch

Sau khi mở tệp, chọn **Dịch sách → Tiếp tục**. Kiểm tra thứ tự các tập và chọn hai ngôn ngữ khác nhau. Để chỉ phân tích nhân vật và lời thoại, chọn **Chỉ phân tích**. Thiết lập nhà cung cấp bằng **Khóa API và thử kết nối**. Trước khi dịch, xem dự toán, dữ liệu gửi đi và mô hình. Kiểm tra khóa, gửi nội dung và chạy lại có các bước đồng ý riêng.

Bạn cũng có thể mở **Cài đặt → Tùy chọn nâng cao → Phân tích và dịch**. Chọn mẫu tiếng Anh, chọn một hoặc nhiều tệp làm các tập của cùng một sách, hoặc **Nạp các tập gốc** của sách Native đang mở. Kiểm tra thứ tự, tên, số chương, số ký tự và phần đầu SHA-256 của từng tệp trước khi gửi. Tệp mới được xếp theo số trong tên. Sách có sẵn giữ thứ tự trong cơ sở dữ liệu. Chọn một ngôn ngữ nguồn chung cho cả bộ. Lần sản xuất mới dùng chung danh sách nhân vật. Đổi thứ tự hoặc thêm tập tạo mã sách khác và có thể phát sinh phí cho cả bộ.

**Token ước tính** hiện ngay dưới tên EPUB hoặc các tập đã chọn và được nhắc lại trước ô đồng ý trả phí. Studio tính trên máy, không cần khóa API. Thay đổi cặp ngôn ngữ, **Chỉ phân tích** hay chế độ chạy lại sẽ cập nhật dự tính. Nếu bản đọc cùng ngôn ngữ với nguyên tác thì phần dịch bằng 0. Nhập vào thư viện và tạo audio cục bộ không dùng token API.

Số đầu vào và đầu ra được làm tròn lên theo chục. Studio dựa trên văn bản các chương được chọn, số câu, nhóm dịch dự kiến, ngữ cảnh lặp lại, hướng dẫn và cấu trúc JSON. Với **Bắt đầu hoặc tiếp tục**, đây là số cho toàn sách trước khi trừ các bước đã hoàn thành. Cách tách token của từng mô hình, phân vai và đối chiếu nhân vật phát sinh, suy luận và lượt gửi lại có thể làm số thực tế khác đáng kể. Xem **Tổng token theo lần sản xuất Native** trong Cài đặt để đối chiếu sau khi chạy.

**Dịch sách** có bốn bước. Chọn nguồn, chọn tác vụ, kiểm tra ngôn ngữ và nhà cung cấp rồi đọc tóm tắt trước khi xác nhận. Mở **Chi tiết nâng cao** để kiểm tra mã băm, địa chỉ API, JSON Schema, streaming và số chương dịch song song. Lần dịch đầu gồm phân tích vai. **Dịch lại** chỉ dùng sau một lần chạy hoàn tất.

Đơn giá nhập tại máy lưu trong `ai-pricing.json` theo địa chỉ API và mã mô hình. Cần giá đầu vào và đầu ra theo triệu token, nguồn, ngày cập nhật và tỷ giá có ngày nếu muốn xem VNĐ. Khi chưa nhập giá, Studio chỉ dùng mức tham chiếu của một số mô hình trên địa chỉ chính thức. Kiểm tra lại với nhà cung cấp trước khi gửi. Dự toán USD và VNĐ áp dụng cho toàn sách theo bước đã chọn. Số token thực lấy từ nhật ký, dấu + cho biết số liệu chưa đầy đủ.

Các lần hoàn tất phân tích hoặc xuất bản đủ điều kiện có thêm `ai-trial/forecast-*.json`. Mất tệp này chỉ ảnh hưởng tới dự toán. Studio chỉ trừ phần đã xác minh trong lần chạy đầu cùng sách, ngôn ngữ, cấu hình và biên nhận. Nếu thiếu bằng chứng, có yêu cầu chưa rõ kết quả, dùng từ xưng hô riêng hoặc bộ phản hồi quá lớn, phần còn lại có thể chưa xác định. Thời gian dự kiến cần tối thiểu ba mẫu đo phù hợp.

**Lưu cấu hình API** ghi địa chỉ, mã mô hình, chế độ JSON Schema và streaming vào `ai-provider.json`. Trong **Khóa API và thử kết nối**, nhập khóa mới, xác nhận rồi bấm **Lưu khóa**. Để xóa khóa, để trống ô nhập và xác nhận xóa. Khóa lưu trong Windows Credential Manager theo địa chỉ HTTPS. Thay hoặc xóa khóa sẽ ảnh hưởng đến các ứng dụng dùng chung khóa đó. Chọn **Dùng khóa đã lưu** trước khi gọi. Thay địa chỉ sẽ xóa nội dung đang nhập và đặt lại xác nhận. **Thử kết nối** gửi một yêu cầu mẫu riêng, không gửi nội dung sách và có thể phát sinh phí.

- **Sau khi phân tích, dịch đồng thời tối đa hai chương** giữ thứ tự phân tích và đối chiếu nhân vật, rồi dịch hai chương độc lập cùng lúc. Các nhóm trong một chương vẫn chạy tuần tự. Khi một yêu cầu lỗi, yêu cầu khác đã gửi có thể vẫn được tính phí. Studio lưu phản hồi hợp lệ và trở về chạy tuần tự khi cần khôi phục.

- **Chỉ phân tích** lưu kết quả quét toàn tập, phân tích và đối chiếu vai. Bỏ chọn rồi tiếp tục với cùng tệp và cấu hình để dịch và tạo sách. Khi chọn ngôn ngữ gốc, Studio bỏ qua dịch.
- Trong **Cài đặt → Kết nối API → Mô hình ngôn ngữ**, bật **Tự gửi lại một lần khi yêu cầu AI bị ngắt** nếu bạn chấp nhận khả năng bị tính phí hai lần. Tùy chọn mặc định tắt và tự tắt khi đóng Noveloud. Nó áp dụng cho mọi kết nối mô hình ngôn ngữ khi tác vụ bắt đầu, kể cả sách đang xếp hàng. Khi mất kết nối hoặc hết thời gian chờ phản hồi, Studio có thể gửi lại mỗi yêu cầu mới một lần, tối đa ba lượt gửi thêm cho cả tác vụ. Bạn có thể tạm dừng hoặc hủy trong lúc chờ. Mỗi lượt có bản ghi riêng trong lịch sử. Yêu cầu còn treo từ lần chạy trước, yêu cầu sửa và lần gửi lại do bạn xác nhận vẫn cần quyết định riêng nếu bị gián đoạn.
- **Bắt đầu hoặc tiếp tục** dùng lại biên nhận hợp lệ trong `ai-trial/checkpoint.sqlite3`. Giữ nguyên tệp, tên, mô hình và tùy chọn. Sau khi ngắt kết nối, xem yêu cầu chưa rõ kết quả và chi phí trước khi cho phép gửi lại một lần. Không xóa nhật ký để khắc phục lỗi. Lần chạy đã hoàn tất có thể được xuất lại thành một sách riêng từ kết quả đã lưu.
- **Dịch lại**, **Phân tích và dịch lại** và **Chạy lại từ đầu** yêu cầu lần trước đã hoàn tất và xác nhận phí riêng. Các bước kế thừa chỉ đọc biên nhận đã khớp. Sách cũ giữ nguyên bản sửa tay.
- Trong **Cài đặt**, chọn **Token theo lần sản xuất** để xem 100 lần sản xuất gần nhất. Mỗi nhóm tính cả các yêu cầu trước lúc tạm dừng hoặc mất kết nối. Dùng mã nhóm 12 ký tự để đối chiếu với **Các lần gửi AI**. Dấu `+` chỉ tổng chưa đủ số liệu, dấu `—` chỉ số liệu chưa được báo. Không cộng thêm cache vào đầu vào hoặc suy luận vào đầu ra.
- Khi quét tập dài, Studio chia nội dung thành nhiều yêu cầu có biên nhận riêng, theo ngân sách 96 KiB cho chỉ dẫn, JSON và schema. Mỗi phần gửi đi có thể phát sinh phí. Sau khi tạm dừng, những phần đã xác minh được dùng lại. Chương được chia ở ranh giới UTF-8. Nếu thông tin nhân vật hoặc tiêu đề chiếm hết ngân sách, quá trình dừng trước khi gửi phần đó.
- **Các lần gửi AI** hiển thị trạng thái gửi, mã HTTP, nhóm lỗi và các mốc thời gian có sẵn. **Đã gửi** xác nhận việc truyền yêu cầu. Chi phí thực tế phụ thuộc nhà cung cấp. Với phản hồi không phát trực tuyến, thời điểm ghi nhận token đầu có thể là lúc nhận đủ phản hồi. Lịch sử cũ thiếu dữ liệu được đánh dấu chưa rõ.
- Có thể chọn tạo M4B một giọng ngay sau khi dịch. Nếu phần audio lỗi, sách đã lưu vẫn mở được trong **Sản xuất**.

Với thư viện đã lưu từ trước, **Nạp các tập gốc** kiểm tra mã băm tệp nguồn và thứ tự chương. Nếu sách chỉ hỗ trợ chép bản dịch sửa tay khớp nguồn, giọng và chỉ dẫn vẫn ở sách cũ. Sao lưu toàn bộ dữ liệu để giữ cả các thư viện đã lưu và nhật ký AI.

### Sửa vai, bằng chứng và ranh giới khi phân tích

Nếu phản hồi có dấu phẩy thừa ở cuối hoặc thiếu dấu phẩy giữa hai đối tượng JSON, Rust thử sửa ngay trên máy. Studio vẫn kiểm tra cấu trúc và nội dung trước khi lưu. Phản hồi bị cắt hoặc trùng khóa bị từ chối.

Nếu vai hoặc trích dẫn minh chứng không hợp lệ và đủ dữ liệu để sửa, Studio lưu bản nháp trong nhật ký riêng. Kiểm tra mã yêu cầu, chọn **Đồng ý sửa kịch bản bằng AI một lần và trả phí nếu có**, xác nhận gửi dữ liệu và bấm **Chạy / Tiếp tục**. Yêu cầu sửa vai dùng danh sách nhân vật, thông tin vai và tối đa sáu câu gốc. Yêu cầu sửa bằng chứng chỉ kèm thông tin liên quan và tối đa bốn câu. Bản dịch sửa tay nằm ngoài yêu cầu này. Những bước còn lại của lần sản xuất vẫn có thể phát sinh phí.

Với câu nằm giữa lời thoại và lời kể, Studio thử xác định ranh giới bằng dấu ngoặc trước. Nếu cần chọn bên, một yêu cầu sửa có tối đa bốn vị trí. Mỗi vị trí chỉ kèm loại hai đoạn, câu đang xét và hai câu liền kề. AI chỉ được chọn bên trái hoặc phải. Trả lời không rõ, sai thứ tự hay sửa trường khác đều bị từ chối.

Nếu mất kết nối trong lúc sửa, bấm **Chạy / Tiếp tục** để kiểm tra lại. Studio yêu cầu xác nhận mới trước lần gửi tiếp theo. Nếu kết quả sửa vẫn sai, việc gửi lại toàn bộ yêu cầu phân tích cần xác nhận riêng. Xem **Lần gửi AI của Native** để đối chiếu từng lần sửa với yêu cầu gốc.

### Chép bản dịch sửa tay và phân vai

Mở sách Native đã phân tích, vào **Phân tích và dịch**, chọn lại đúng tệp hoặc mẫu ban đầu và cặp ngôn ngữ. Bật **Chép bản dịch sửa tay**, kiểm tra tên sách nguồn rồi xác nhận phạm vi và phí của lần chạy. Tùy chọn mặc định tắt. Yêu cầu bản đầu của dự án và của mỗi tập trong kho Native riêng.

Studio kiểm tra tệp, nội dung chương, bản đọc và trạng thái bản sửa trước khi chạy. Lời sửa tay được chép cục bộ sau bước dịch. API vẫn có thể tính phí dịch cả đoạn đó. Sách mới giữ cả bản máy lẫn bản tay. Nếu bản sửa thay đổi giữa chừng hoặc đoạn đã sửa bị tách, gộp, Studio dừng trước khi lưu sách mới và tạo audio. Kiểm tra lại sách cũ. Có thể bỏ chọn chép và dùng **Bắt đầu hoặc tiếp tục** với cùng cấu hình để tạo bản riêng từ biên nhận hợp lệ. Không chọn chạy lại có phí chỉ để xuất lại.

**Chép giọng, vai, xưng hô và chỉ dẫn đọc** giữ giọng mặc định, các vai đã khóa, lựa chọn người nói, người nghe và ngôi kể sửa theo đoạn, cùng các quy tắc đã duyệt của bản dịch. Khi đổi vai hoặc xưng hô, kiểm tra lại những câu dịch máy được đánh dấu trước khi tạo audio. Nếu thiếu nhân vật, tên hoặc biên đoạn đã đổi, Studio dừng để tránh gán sai người. Quy tắc chưa duyệt vẫn ở sách cũ.

Từ bản 31, Studio đánh dấu cảm xúc bạn chọn cho lời thoại. Khi chép chỉ dẫn, bản mới nhận các lựa chọn đã đánh dấu, kể cả khi bạn đổi về trung tính. Cảm xúc tự động và cảm xúc từ bản cũ chưa có dấu sửa tay sẽ theo kết quả phân tích mới. Khoảng nghỉ nguyên tác giữ vị trí theo ký tự Unicode. Mốc cuối đoạn dịch đi theo cuối câu mới. Mốc bên trong đoạn cần lời dịch khớp, kể cả khi hai bản dài bằng nhau. Hãy bật thêm **Chép bản dịch sửa tay** nếu đã đặt mốc trên đoạn bạn từng sửa. Nếu không khớp, Studio giữ sách cũ và dừng trước khi lưu sách mới.

**Gửi từ xưng hô đã duyệt cho API dịch** là quyền riêng, mặc định tắt. Chọn khi dịch lại để đưa từ xưng và từ gọi vào đúng nhóm có lời thoại khớp nhân vật. Studio giữ ghi chú ở máy. Mỗi từ xưng hoặc từ gọi gửi cho API giới hạn ở 80 ký tự. Khi tiếp tục, dùng lại lựa chọn và quy tắc của lần gửi đầu. Khi đã dịch xong, thay đổi từ xưng hô cần một lượt dịch lại có xác nhận phí.

## Tạo audio trực tiếp và xử lý nhiều sách

1. Chọn một tệp hoặc thư mục và bấm **Mở sách**. Kiểm tra ngôn ngữ gốc. Nếu EPUB thiếu mã ngôn ngữ, chọn và xác nhận ngôn ngữ trước khi tiếp tục.
2. Chọn **Tạo sách nói**. Khi làm với một cuốn, có thể đánh dấu **Lưu vào thư viện** để nhập nguồn sau khi xuất thành công. Bấm **Tiếp tục** để xem các bộ giọng trên máy. Nếu thiếu giọng, chọn **Cài bộ giọng…**. Kiểm tra dung lượng trước khi tải. Đóng cửa sổ cài để trở lại sách.
3. Chọn **Đổi giọng** để xem giọng kể chuyện và **Nghe thử** để nghe đoạn đầu. **Tùy chọn nâng cao** cho phép nhập mã giọng, dùng SML hoặc bật stereo. Việc đổi giọng tại đây độc lập với phân vai trong Studio.
4. Chọn **MP3 · Phổ biến** hoặc **M4B · Có mốc chương**. Dùng **Lưu thành…** để chọn đường dẫn trước hoặc chọn khi bấm tạo. Dùng tên tệp mới ngoài thư viện. Sau khi xuất, chọn **Nghe ngay** để mở tệp bằng ứng dụng mặc định hoặc chọn **Mở thư mục**. Xuất tệp cần FFmpeg và FFprobe.

Trong **Nhập sách**, có thể chọn nhiều tệp bằng Ctrl hoặc Shift, hoặc dán văn bản tối đa 1 MiB. Khi nghe thử nhiều tệp, Studio dùng tệp đầu tiên. Với nhiều tệp, chọn thư mục đích. Studio dùng tên từng tệp nguồn và thay phần mở rộng. Nếu hai tên trùng nhau, Studio giữ tệp đã có và báo lỗi cho mục sau. Sau lỗi hoặc hủy, danh sách chỉ giữ các tệp chưa hoàn tất. Dùng **Mở thư mục kết quả** để xem các bản đã lưu.

Chế độ trực tiếp tạo dự án tạm, giữ cache đoạn giọng và chỉ nhập sách khi bạn chọn lưu. Chọn **Thêm vào thư viện** nếu muốn lưu sách, phân vai hoặc đọc lại trong Studio. Cả hai chế độ đều chạy trên máy. Chỉ trang **Phân tích và dịch** mới có tùy chọn gửi sách đến API.

- **Chọn thư mục** lấy tối đa 1.000 tệp được hỗ trợ, theo thứ tự số trong tên. Studio bỏ qua thư mục con, liên kết, tệp ẩn, tệp hệ thống và tệp tạm Office. Mỗi tệp là một sách độc lập.
- **ZIP và CBZ** được tính là một sách mỗi tệp. ZIP chứa các chương TXT, RTF, HTML, HTM, XHTML, FB2 hoặc chỉ chứa ảnh. CBZ chứa ảnh. Không trộn chương chữ và ảnh trong một ZIP. Giới hạn 1.000 mục, 32 MiB mỗi mục, 256 MiB cho tệp nén và tổng dữ liệu được đọc sau giải nén. Studio đọc trong bộ nhớ theo thứ tự 1, 2, 10 và giữ nguyên tệp nguồn.
- **RTF** đọc văn bản hiển thị, Unicode, UTF-8 và các bảng mã Windows 1250–1258 được hỗ trợ. **MOBI 6** nhận tệp .mobi hoặc .azw không mã hóa, UTF-8 hoặc Windows-1252, dạng thô hoặc nén PalmDOC. Giới hạn 32 MiB cho mỗi tệp và phần văn bản sau giải nén. Chưa hỗ trợ KF8, AZW3, HUFF/CDIC, DRM hoặc DOC nhị phân.
- DOCX, ODT và FB2 dùng nội dung văn bản chính và các tiêu đề được hỗ trợ. HTML, HTM và XHTML dùng bộ đọc văn bản của EPUB. Studio không chạy macro hoặc tải nội dung liên kết. Giới hạn tài liệu chính là 32 MiB sau giải nén.
- Windows OCR đọc PNG, JPEG, BMP, TIF và TIFF theo ngôn ngữ gốc đã chọn. Cần có gói OCR tương ứng trên Windows. Mỗi ảnh tối đa 32 MiB, 128 trang, 24 triệu điểm ảnh mỗi trang và 128 triệu điểm ảnh toàn tệp. Windows có thêm giới hạn chiều rộng và chiều cao. Nên nhập vào thư viện để kiểm tra kết quả nhận dạng trước khi tạo giọng. Mặc định, PDF dùng lớp chữ. **OCR tất cả trang PDF** nhận dạng lại từng trang của mọi PDF đang chọn, kể cả trang đã có chữ. Tối đa 1.000 trang, 192 DPI và cạnh dài 2.800 px theo giới hạn Windows. Có thể tạm dừng hoặc hủy giữa các trang.

### Thẻ SML

Bật **Dùng thẻ SML** khi tổng hợp giọng. Ví dụ dưới đây chèn 1,25 giây im lặng rồi chuyển giọng. Thay ID bằng mã giọng phù hợp trong **Sản xuất → Danh sách giọng**.

```text
Đèn biển vừa sáng. [pause:1.25] [voice:ID]Tàu đã về![/voice]
```

- `[break]` thêm 450 ms và `[pause]` thêm 1.300 ms cố định. `[pause:N]` nhận từ 0.001 đến 30 giây sau lời đọc, tối đa ba chữ số thập phân và tổng một giờ mỗi chương. Khoảng lặng này được tính vào mức nghỉ tối thiểu.
- `[voice:ID]…[/voice]` chỉ chọn mã trong danh sách giọng cục bộ. Studio từ chối đường dẫn chỉ định trong sách.
- OmniVoice có thể dùng mẫu đã lưu qua `[emotion:sadness]…[/emotion]`. Các giá trị hỗ trợ gồm `happiness`, `sadness`, `anger` và `neutral`. Thiếu mẫu cảm xúc sẽ báo lỗi, riêng neutral có thể dùng giọng gốc. Các bộ đọc khác bỏ qua chỉ dẫn cảm xúc và vẫn đọc lời bên trong.
- Thẻ chỉ ảnh hưởng đến tổng hợp giọng mới. Bản gốc, TXT xuất ra và MP3 đã có vẫn giữ nguyên. Khi tắt SML, văn bản trong ngoặc vuông được chuyển thẳng cho bộ đọc.

## Sản xuất và giọng đọc

Chọn bản đọc trong Reader rồi chọn một chương, một tập hoặc tất cả chương trong **Studio**. Có thể xuất TXT, TXT song ngữ và 10 định dạng audio mono hoặc stereo. Stereo nhân cùng lời đọc ra hai kênh. M4B, M4A, MP4 và MOV có mốc chương. MP3, M4B, M4A, MP4 và FLAC có thể kèm bìa. Các lựa chọn còn lại là WAV, OGG, AAC và WebM. MP4, MOV và WebM chỉ có nội dung audio. Chọn tên mới bên ngoài thư viện. Khi có MP3 chương còn hiệu lực, chọn ghép lại để bỏ qua tổng hợp. Đối với audio mới, chọn bộ đọc, giọng mặc định, giọng riêng theo tên nhân vật, khoảng nghỉ và bìa. Tự gán cục bộ chỉ điền các vai còn trống trong chương. Lưu phân vai và mở khóa trước khi thay bản đã khóa.

Nút **Đọc thử** bên cạnh câu mở Sản xuất với đoạn đó. Dùng **Nghe thử** để phát phần đầu có thể đọc. Đoạn WAV được kiểm tra trước khi tái sử dụng. Nếu tạm dừng, chờ bước hiện tại kết thúc. Sau khi hủy, chọn lại cùng đầu vào và cấu hình để dùng lại kết quả đã có. MP3 xuất mới từ một chương có chỉ mục phát riêng theo nội dung.

Studio nhúng bốn tệp Python từ [worker](worker/) để cài TTS. Trên máy phát triển, Studio tự tìm worker khi EXE nằm trong cây mã nguồn Native có Cargo manifest của workspace và của `reader-speech`. Khi `runtime/` nằm cạnh `native/`, Studio dùng model và môi trường ở thư mục cha với worker Native. Để dùng kho cũ ngoài cây mã nguồn, chỉ định thư mục gốc tin cậy bằng đường dẫn tuyệt đối trong `STORY_AUDIOBOOK_ROOT`. Thứ tự tìm trong thư mục đã chỉ định là `native/worker/`, `worker/` rồi `src/story_audiobook/speech/`. Thư mục đang mở trong trình đọc không tham gia tìm worker. Đọc chữ Hán tiếng Nhật qua eSpeak NG cần Python 3.11 trở lên và `pykakasi` trong môi trường của dự án. Nếu không tìm thấy bộ chuyển kana, hãy kiểm tra môi trường trong thư mục runtime đã chọn. Chọn **OmniVoice · Native** để thiết kế giọng hoặc nhập mẫu WAV có quyền sử dụng kèm lời chính xác. Có thể thêm biến thể cảm xúc. Chỉ giọng thuộc kho Native chưa gán mới được chuyển vào thư mục lưu trữ. **Xác minh tệp model** đối chiếu tệp cục bộ với manifest, không cài Python hoặc tải model.

## Phiên bản và tập sách

Trong **Cài đặt**, chọn **Xem các bản** với sách hỗ trợ quản lý phiên bản. Chọn phạm vi dự án hoặc tập hiện tại. Bản đang mở và bản chính có thể khác nhau. **Tạo bản mới** bắt đầu từ nguyên tác. Chuyển về bản trước để đọc lại bản dịch, giọng và audio của bản đó. Chọn **Ngôn ngữ tập mới** rồi **Thêm tập…** để thêm EPUB, PDF có lớp chữ, TXT, MOBI 6, AZW tương thích, RTF, DOCX, ODT, FB2, HTML, HTM hoặc XHTML. Chế độ tự động dùng thông tin EPUB nếu có. Nên chọn ngôn ngữ cụ thể để có thể tạo audio. Studio lưu nguyên tệp, kiểm tra mã băm trùng và thêm các chương trong một giao dịch. Dự án phân tích có ngôn ngữ từng tập khác nhau có thể bị giới hạn chỉnh sửa. Riêng Lighthouse vẫn dùng **Thêm tập TXT** với UTF-8. Nếu lần thêm bị ngắt, dùng **Khôi phục thêm tập** để đối chiếu giao dịch với tệp đã tạo. Bản sao trước thay đổi nằm trong thư mục con `.native-version-backups` của dự án. Lighthouse và một số thư viện đã lưu có nút **Lưu trữ bản MP3 ghép hiện tại**. Cần tệp còn hiệu lực, đúng mã băm, kích thước và thời điểm sửa theo biên nhận.

## Sửa bản dịch

Với sách đã phân tích trong thư mục Books, Studio cho phép sửa bản dịch khi bản 1 đang hoạt động và dữ liệu hợp lệ. Một số thư viện đã lưu hỗ trợ sửa ở phiên bản đang dùng. Trước khi ghi, Studio kiểm tra lại ID sách, bản đọc và nội dung câu. Thư viện ngoài, bản khôi phục ở vị trí khác và sách nhập chưa phân tích vẫn chỉ đọc.

Nhấp đúp `Try-Editor.cmd` trong `native/` để mở *The Coastal Lighthouse* ở bản tiếng Việt. Nếu chưa có thư viện mẫu, tạo bằng lệnh trong mục kiểm thử bên dưới.

1. Chọn **Sửa câu** trong chế độ chia đoạn. Ô phía trên hiển thị nguyên tác. Gõ vào ô bản dịch và chọn **Lưu** hoặc nhấn Ctrl+S. Bản dịch chỉ chứa khoảng trắng bị từ chối.
2. Mở lại câu. **Dùng bản dịch máy** bỏ bản sửa tay và lấy lại kết quả đã lưu, không gửi yêu cầu AI. **Giữ bản sửa** có khi câu đã sửa tay cần duyệt lại. Muốn bỏ phần vừa gõ, chọn **Hủy**.
3. Đóng rồi mở lại bằng cùng tệp lệnh để xem thay đổi. Nếu một ứng dụng khác đã lưu câu đó, hãy sao chép bản nháp, hủy, tải lại thư viện và kiểm tra câu trước khi thử lại.

Lệnh tương đương khi đứng tại `native/` là `.\target\release\story-audiobook-native.exe --edit-demo .\target\m2-demo`. Chỉ phiên bản 2 của sách mẫu có dấu nhận diện `native_demo=lighthouse-v1` được bật sửa, với schema v12, nguyên tác tiếng Anh và bản dịch tiếng Việt. Trình ghi từ chối dự án có tác vụ Studio, bản xuất tổng hợp hoặc ngôn ngữ riêng từng tập. Đây là giới hạn của bản thử. Chưa áp dụng quy trình này cho sách sản xuất.

### Sao lưu và phục hồi dữ liệu mẫu

Một luồng Rust xử lý lần lượt các thay đổi. Mỗi lần ghi giữ khóa `.project.lock` ở thư mục dự án, kiểm tra lại phiên bản, nguồn và bản dịch trong giao dịch SQLite. Trước khi thay đổi, SQLite Backup API tạo bản sao database đang dùng trong `target/m2-demo/lighthouse/.native-backups/`. Mỗi bản sao được kiểm tra toàn vẹn và khóa ngoại. Chưa tự dọn bản sao. Nếu nội dung thay đổi, ứng dụng xóa mốc ngắt nghỉ của câu trong bản dịch tương ứng. Khi lưu thay đổi, chỉ audio của chương và bản đọc tương ứng bị đánh dấu cũ.

Dùng công cụ sau để phục hồi database mẫu vào thư mục mới. Đóng ứng dụng đang ghi trước. Thư mục cha phải có sẵn. Nếu thử phục hồi sau sự cố, có thể thay đường dẫn bản sao bằng đường dẫn `project.db` của bản mẫu đang dùng. Giữ nguyên các tệp WAL và journal bên cạnh. Công cụ phục hồi trên bản sao tạm, kiểm tra tính toàn vẹn rồi mới đặt kết quả vào thư mục đích.

```powershell
$backup = Get-ChildItem .\target\m2-demo\lighthouse\.native-backups\*.sqlite3 |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
cargo run --release --locked -p reader-storage --example restore_demo -- $backup.FullName .\target\m2-demo\restored
.\target\release\story-audiobook-native.exe .\target\m2-demo
```

Bản phục hồi là dự án đọc riêng, gồm database của một phiên bản. Bản sao này chưa bao gồm media, nguồn nhập, catalog, các phiên bản khác và lịch sử token toàn thư viện. Công cụ không thay thế thư mục đã tồn tại.

## Sao lưu và quyền truy cập

Dừng tác vụ và đóng các phiên khác trước khi sao lưu. **Sao lưu** mặc định chỉ sao chép Books. Có thể chọn thư viện đang mở, hoặc chọn **Sao lưu toàn bộ dữ liệu Native** để giữ cả checkpoint AI, giọng, phân vai, dấu trang, audio cục bộ và tùy chọn. Bỏ chọn tệp AI bằng **Dùng mẫu tiếng Anh** trước khi sao lưu toàn bộ. Bảo vệ bản sao như bản thảo gốc. Sao lưu toàn bộ bỏ qua kho model và môi trường Python trong `TTS\v1`. Khóa Windows và tệp xuất ở nơi khác cần quản lý riêng.

**Khôi phục** xác minh tệp và SQLite, tạo thư mục mới, tùy chọn nâng bản sao v8/v11 lên v12. Khi khôi phục cả workspace, Studio mở Books trong bản sao để kiểm tra. Nhật ký ở bản sao chưa tự thay thế nhật ký đang dùng. Đối chiếu mọi lần gửi sau ngày sao lưu trước khi tiếp tục công việc trả phí.

MCP mặc định tắt. **Bật MCP** cho phép đọc thông tin thư viện, trạng thái tác vụ và lịch sử token qua named pipe trong tài khoản Windows. Muốn chia sẻ cả nội dung, bật riêng tùy chọn cho sách và bản đọc hiện tại trước khi kết nối, đồng thời chạy `reader-mcp.exe --allow-text`. Quyền này bao gồm nguyên tác và các chương được chọn. Đổi bản đọc hoặc sách sẽ đóng cầu nối đã cấp quyền văn bản. Thay thư viện hoặc thoát Studio luôn đóng kết nối. Để điều khiển, cấp quyền riêng trong Studio và chạy adapter với `--allow-controls`. `pause_job` và `resume_job` cần đúng sách, phiên bản, mã tác vụ và xác nhận. `run_project` chỉ nhận yêu cầu tổng hợp giọng cục bộ hoặc ghép audio. Chọn tệp đầu ra mới trong Studio, kiểm tra phạm vi rồi duyệt trong cửa sổ Studio. Sau khi mất kết nối, dùng `get_job` để kiểm tra trước khi quyết định. MCP không được gửi nội dung cho AI hay duyệt phí. Xem [giao thức](crates/bridge/README.md).

## Phạm vi dữ liệu

Reader mở trực tiếp văn bản dự án v8, v11 và v12 đã ghi xong xuống ổ đĩa cục bộ. Khi mở trực tiếp v8 và v11, ứng dụng giữ nguyên schema cũ và tắt phát audio khi thiếu chỉ mục v12. Các phiên bản khác chưa được hỗ trợ. Rust chọn phiên bản dự án qua `.project-runs/catalog.sqlite3` và phiên bản từng tập qua `active_chapters`. Nếu đã có thư mục quản lý phiên bản nhưng thiếu catalog, hoặc đường dẫn này là liên kết kể cả khi đã mất đích, Reader từ chối mở sách. Chỉ dự án cũ không có thư mục quản lý phiên bản mới có thể dùng bản 1 mà không cần catalog. Từ bản 13c, sao lưu, kiểm tra và khôi phục cũng từ chối thư mục phiên bản thiếu catalog, kể cả khi các mã băm khớp. Nếu gặp lỗi, giữ lại dữ liệu hiện có và kiểm tra bản sao đầy đủ trước đó. Không xóa thư mục phiên bản để mở bản 1. Trên Windows, ứng dụng giữ handle chỉ cho phép đọc trong khi truy vấn database, từ chối WAL hoặc journal còn dữ liệu và tránh tạo file phụ bằng `mode=ro&immutable=1`. Với thư viện đang mở để ghi, hãy đóng Studio cũ bình thường trước khi tải lại. Không xóa `-wal` hay `-journal` thủ công.

Bản thử có thể bỏ qua thư mục dùng junction, symlink hoặc reparse point, kể cả một số thư mục OneDrive. Để thử trên dữ liệu như vậy, dùng bản sao cục bộ đã đồng bộ đầy đủ. Tệp MP3 của chương được giữ mở ở chế độ chỉ đọc trong lúc chương được chọn. Đóng bản thử trước khi thay tệp âm thanh từ bên ngoài.

Trình đọc hiện văn bản ngay khi có dữ liệu. Trong lúc kiểm tra MP3, chức năng phát và nhảy đến câu chưa khả dụng. Chuyển chương sẽ hủy việc tính mã băm đang chạy và bỏ qua kết quả đến muộn. Trình phát dùng MP3 chương có chỉ mục waveform v1 và cue. Kiểm tra trạng thái, dấu nhận diện, dung lượng, thời điểm sửa và SHA-256 nếu dự án có lưu biên nhận. Nếu chỉ còn file MP3 ghép, index không khớp hoặc audio cũ, phần văn bản vẫn mở được. Trình đọc chưa định vị câu trực tiếp trong tệp audio ghép.

## Build từ mã nguồn

Để kiểm thử riêng hàng đợi, chạy `cargo test --locked -p reader-queue` từ `native/`. Lệnh này chạy cả kiểm thử đơn vị và tích hợp SQLite mà không biên dịch Studio. Khi sửa phần gọi từ Studio, chạy thêm kiểm thử ứng dụng tương ứng.

Chỉ cần cây mã nguồn `native/` để biên dịch Studio, công cụ quản lý model và adapter MCP. Bốn tệp trong `worker/` được nhúng theo byte, nên cần giữ nguyên cả dấu xuống dòng để tiếp tục nhận diện các bộ đọc đã cài. Dùng `python -I -S -B worker/test_standalone.py` để kiểm tra việc nạp các tệp này trong thư mục trống.

Dùng Rust stable 1.95 trở lên và bộ công cụ C/C++ phù hợp với target Windows x64. Workspace dùng Slint 1.19.1 với Winit và software renderer. SQLite được biên dịch kèm `rusqlite`. Chạy các lệnh sau từ `native/`.

```powershell
cargo build --release --locked --workspace --bins --examples
cargo fmt --all --check
cargo clippy --release --workspace --all-targets --locked -- -D warnings
```

Lệnh kiểm thử tương thích cần bộ tham chiếu Python theo hướng dẫn bên dưới.

Bản thử trên máy phát triển được build bằng `rustc 1.100.1` cho `x86_64-pc-windows-gnu`, GCC 16.2.0 từ w64devkit và `RUSTFLAGS=-C link-self-contained=yes -C linker=x86_64-w64-mingw32-gcc`. Trên máy đã chuẩn bị sẵn công cụ cục bộ, mở Git Bash trong `native/` và chạy `source .tools/env.sh` trước các lệnh Cargo. `.tools/` và `target/` chỉ tồn tại cục bộ. Bản MSVC chưa được kiểm chứng.

### Môi trường kiểm thử tương thích

Các bài đối chiếu hai chiều dùng bộ tham chiếu Python riêng để đọc và ghi dữ liệu thử. Chuẩn bị bộ tham chiếu trong cùng phiên chạy Cargo. Bộ này nằm ngoài gói Studio.

Trên Windows, mở PowerShell trong `native/` với Git, Python 3.12, FFmpeg và Rust trong PATH. [Use-TestReference.ps1](tools/Use-TestReference.ps1) xuất 56 tệp Python từ commit lưu trữ đã ghim vào thư mục mới bên dưới `target/`. Lệnh này tạo môi trường riêng, sinh thư viện mẫu và đặt các biến kiểm thử trong phiên PowerShell hiện tại. Nếu thiếu commit lưu trữ, [khôi phục nhánh từ bundle](WEBAPP-CUTOVER.md#quay-lại-webapp-mà-không-thay-đổi-cây-đang-mở) trước.

```powershell
.\tools\Use-TestReference.ps1
& $env:READER_REFERENCE_PYTHON -I -S -B .\worker\test_standalone.py -v
.\tools\Invoke-HeavyCheck.ps1 { cargo test --workspace --locked }
```

Để chuẩn bị thủ công trong Git Bash, chạy từ gốc repo có nhánh lưu trữ. Dùng thư mục đích mới.

```bash
mkdir -p native/target
ref=$(mktemp -d native/target/reference-XXXXXX)
git archive archive/webapp-before-native-29b -- src/story_audiobook/{__init__.py,errors.py,json_types.py,chat,pipeline,projects,speech} tests/test_prompt_wire.py | tar -xf - -C "$ref"
python -m venv --without-pip "$ref/python"
export READER_REFERENCE_ROOT="$(cd "$ref" && pwd -W)"
export READER_REFERENCE_PYTHON="$READER_REFERENCE_ROOT/python/Scripts/python.exe"
cd native
PYTHONPATH="$READER_REFERENCE_ROOT/src" "$READER_REFERENCE_PYTHON" -B -X utf8 tools/make_demo.py target/demo-reference
export READER_DEMO="$(pwd -W)/target/demo-reference"
cargo test --workspace --release --locked
```

Nếu dùng ZIP mã nguồn độc lập, giải nén riêng `python-reference.zip` rồi đặt hai biến trên trỏ tới thư mục đã giải nén và trình thông dịch thử nghiệm. Dùng Python 3.12 và FFmpeg/FFprobe. Với `generate_fixtures.py --check`, cần thêm pytest và đặt `PYTHONPATH` thành `$READER_REFERENCE_ROOT/src` cho riêng lệnh đó. Dữ liệu âm thanh mẫu cho kiểm thử nằm ở `test-support/the-letter.mp3`. Không cài mã tham chiếu vào môi trường TTS.

### Kiểm tra bố cục Slint

Bản `slint-viewer` 1.19.1 dùng cho thử nghiệm đặt trong `.tools/viewer/`. Có thể chạy `.\.tools\viewer\slint-viewer.exe --check ui\studio.slint` để kiểm tra cú pháp hoặc thay `--check` bằng `--auto-reload` để xem bố cục khi sửa tệp. Dùng bài kiểm thử Slint bên dưới khi cần nạp sách thật và kiểm tra thao tác trong ứng dụng.

## Kiểm tra đọc dài trên CPU

Từ Git Bash trong `native/`, dùng `source .tools/env.sh` rồi chạy trên các bộ đọc đã có. Mỗi bộ đọc dùng một worker cho 12 lượt, mỗi lượt bốn câu tiếng Anh tổng hợp. Kiểm tra tần số lấy mẫu, tín hiệu PCM, thời lượng và việc dùng lại tiến trình. Khi thử bộ đọc ngoài runtime của repo, chỉ định cả `READER_LONG_CPU_SUPERTONIC_MODEL` và `READER_LONG_CPU_SUPERTONIC_PYTHON` hoặc cặp tương ứng với `KOKORO`.

~~~bash
READER_LONG_CPU_ENGINES=kokoro,supertonic cargo test --release --locked -p reader-speech --test long_cpu -- --ignored --nocapture
~~~

## Kiểm thử đối chiếu

Các ca tích hợp dùng thư viện mẫu, môi trường Python của dự án và phiên Windows có màn hình. Tạo thư viện bằng môi trường Python của repo và FFmpeg trong `PATH`. Công cụ yêu cầu thư mục đích mới để tránh ghi đè. Nếu `target/m2-demo` đã được tạo bằng công cụ hiện tại, bỏ qua lệnh tạo mẫu để giữ bản sửa tay. Để chạy kiểm thử sau khi sửa mẫu, tạo bộ mẫu mới ở thư mục khác rồi đặt `READER_DEMO` tương ứng.

```powershell
..\.venv\Scripts\python.exe tools\make_demo.py target\m2-demo
$env:READER_DEMO = (Resolve-Path target\m2-demo).Path
$env:READER_AUDIO_TEST = '1'
$env:READER_TRIAL_TTS = '1'
$env:STORY_AUDIOBOOK_KANA_PYTHON = (Resolve-Path ..\.venv\Scripts\python.exe).Path
cargo test --workspace --release --locked --no-fail-fast -- --include-ignored --test-threads=3 --skip process_child_helper --skip online_tts_install --skip long_cpu_offline_synthesis --skip isolated_windows_credential_lifecycle --nocapture
cargo run --release --locked -p reader-storage --example inspect -- target\m2-demo en
```

Kiểm tra mở lại thư viện đã lưu dùng dữ liệu tổng hợp trong thư mục tạm. Khi đặt `READER_TRIAL_TTS=1`, bài thử Studio còn tạo MP3 VieNeu ở chương ngắn sau khi mở lại. Chạy riêng chương 67 đoạn với hai biến dưới đây. Giới hạn chờ dài hơn chỉ áp dụng cho kiểm thử.

```powershell
$env:READER_TRIAL_TTS = '1'
$env:READER_MIGRATION_LONG_TTS = '1'
try {
    cargo test --release --locked -p story-audiobook-native --bin story-audiobook-native saved_library_edit_reopen_and_export -- --nocapture
} finally {
    Remove-Item Env:READER_MIGRATION_LONG_TTS
}
```

Để kiểm tra từng khung hình Sakuga trên bộ dựng phần mềm của Slint, chạy lệnh sau từ thư mục `native` trong PowerShell đã cấu hình Cargo. Bài thử dùng đồng hồ mô phỏng với thao tác thật trên các điều khiển. Mỗi chuỗi ảnh có trạng thái nghỉ, nhấn và sáu thời điểm sau khi thả nút. Ảnh `drag.ppm` ghi lại lúc kéo dạng sóng.

```powershell
New-Item -ItemType Directory -Force target/sk-shots | Out-Null
$env:READER_SCREENSHOTS = (Resolve-Path target/sk-shots).Path
cargo test --release --locked -p story-audiobook-native sakuga_ -- --test-threads=1
ffmpeg -v error -y -i target/sk-shots/impact-%d.ppm -vf 'crop=274:160:546:530,tile=4x2:padding=2:color=0xcec9e7' -frames:v 1 target/sk-shots/impact.png
```

Để đo tốc độ cuộn, chạy riêng bài sau. Reader hiển thị 4.000 đoạn song ngữ tự tạo trong cửa sổ 1.360 × 790 px logic. Bài thử phát sự kiện cuộn trong 10 giây. Lấy các mẫu một giây ở giữa từ dòng `average frames per second` của Slint. Bỏ mẫu đầu và cuối. Số sự kiện cuộn khác số khung hình được dựng. Kết quả đo bộ dựng phần mềm, chưa đo tần số quét vật lý của màn hình.

```powershell
$env:READER_MEASURE_SCROLL = '1'
$env:SLINT_DEBUG_PERFORMANCE = 'refresh_lazy,console'
try {
    cargo test --release --locked -p story-audiobook-native native_reader_journey -- --ignored --nocapture
} finally {
    Remove-Item Env:READER_MEASURE_SCROLL, Env:SLINT_DEBUG_PERFORMANCE
}
```

Ca `gutenberg_mobi6` đọc riêng [mẫu Project Gutenberg](https://www.gutenberg.org/cache/epub/11/pg11.mobi) lưu ở `target/e2a-09/pg11.mobi`. Chạy `cargo test --release --locked -p reader-importer --test mobi gutenberg_mobi6 -- --ignored` sau khi có mẫu. Kiểm thử ngoại tuyến vẫn kiểm tra dữ liệu MOBI tự tạo.

Bài `online_tts_install` tải thật vào thư mục tạm, tách khỏi bộ kiểm thử trên. Để chạy riêng, đặt `$env:NATIVE_TTS_SMOKE = 'espeak,vieneu'` rồi chạy `cargo test --release --locked -p story-audiobook-native online_tts_install -- --ignored --nocapture`. Chỉ chọn các model muốn tải.

Lượt đầy đủ cần thiết bị audio, GPU NVIDIA, VieNeu, OmniVoice, eSpeak NG, Python có pykakasi, FFmpeg/FFprobe với libvorbis, Windows PowerShell và gói Windows OCR tiếng Anh. `process_child_helper` là điểm vào giả lập tiến trình lỗi, chỉ chạy qua các ca kiểm thử gọi nó. Các bài đối chiếu checkpoint tự sinh database Python trong thư mục tạm. Xem [số đo đối chiếu](WEB_BASELINE.md).

Mẫu dùng MP3 có sẵn trong `docs/landing/`, hai tập, phiên bản dự án và tập đang dùng khác bản chính, câu đã sửa và chương 320.000 ký tự. Tập tin `expected.json` ghi kết quả từ Python. Ca đối chiếu tạo bản sao riêng để thử MP3 bị đổi dù giữ kích thước và thời gian sửa. Ca Slint mở cửa sổ tạm, thử tua, đổi ngôn ngữ, lọc chương và nhảy đến cuối chương dài. `READER_AUDIO_TEST=1` kiểm tra phát thật với âm lượng bằng 0. Bỏ biến này trên máy không có thiết bị audio. Đặt `READER_SCREENSHOTS` thành một thư mục có sẵn nếu cần lưu ảnh PPM của sách mẫu.

Thư mục con `legacy` chứa hai dự án v8 và v11 tạo từ schema v8 và các hàm nâng cấp của Python. Trong thư mục tạm, công cụ nâng bản sao từng database lên v12, kiểm tra khóa ngoại, giọng đã khóa, bản dịch sửa tay và hai trạng thái công việc mô phỏng `done` và `uncertain`. Rust đọc trực tiếp các bản cũ, so sánh với kết quả Python và kiểm tra toàn bộ byte trong database cùng danh sách file sau khi mở. Có thể chọn thư mục `legacy` trong ứng dụng để thử riêng các sách này.

Lệnh `inspect` in lần lượt số thứ tự sách, phiên bản dự án, ID tập, ID chương, số đoạn, số cue, trạng thái có audio và SHA-256 đối chiếu nội dung, bản dịch, waveform, cue. Công cụ không in văn bản sách. Hãy dùng trên bản sao khi làm kiểm thử.

### Đo thời gian hiển thị chương

Đặt `READER_DEMO` thành thư viện mẫu hoặc bản sao riêng có ít nhất hai chương có nội dung ở sách đầu tiên. Chạy phép đo riêng vì Windows chỉ cho tạo một vòng lặp Winit trong tiến trình kiểm thử.

```powershell
$env:READER_MEASURE = '1'
$env:READER_MEASURE_AUDIO = '1'
try {
    cargo test --release --locked -p story-audiobook-native native_reader_journey -- --ignored --nocapture
} finally {
    Remove-Item Env:READER_MEASURE, Env:READER_MEASURE_AUDIO
}
```

Đo từ khi bắt đầu tạo cửa sổ Slint đến khi có nội dung và dựng được một khung hình. Sau đó chuyển chương tuần tự 40 lần, quay về đầu khi hết sách. Mỗi lần đo gồm xử lý sự kiện, đọc SQLite, lấy thông tin MP3 nếu có, chờ kiểm tra trạng thái theo chu kỳ 5 ms và dựng ảnh trong bộ nhớ. Khi bật `READER_MEASURE_AUDIO`, phép đo chờ kiểm tra MP3 rồi mới dựng khung hình và ghi riêng thời gian sẵn sàng phát. Bỏ biến này để đo thời gian đọc được chữ trong khi xác minh audio chạy nền. Công cụ chỉ in thời gian, không ghi ảnh hay nội dung sách. Kết quả không bao gồm thời gian Windows tạo tiến trình hoặc chờ màn hình vật lý làm mới.

Để đo lại trên Windows với thư viện Lighthouse, chạy `cargo test --release --locked -p story-audiobook-native --no-run` và lấy đường dẫn tệp kiểm thử `story_audiobook_native-<hash>.exe` do Cargo in ra. Từ thư mục Native chạy `..\.venv\Scripts\python.exe tools\measure_reader.py <đường-dẫn-EXE-kiểm-thử>`. Mặc định công cụ đo năm lượt, mỗi lượt 40 lần đổi chương có chờ âm thanh, rồi cuộn 4.000 đoạn song ngữ trong 10 giây. Thêm `--contention --runs 3` để so sánh hai lượt đo trên cùng một CPU logic, một lượt chạy riêng và một lượt có thêm một luồng tính toán. Công cụ giới hạn CPU của chính nó và tiến trình con, khôi phục cấu hình khi kết thúc. Chỉ số FPS do Slint phần mềm báo, tách biệt với tần số quét màn hình. Khi đối chiếu hiệu năng, ghi rõ các tác vụ khác trên máy và dùng cùng một tệp kiểm thử.

Có thể đo riêng RAM và VRAM cho hai thử nghiệm CUDA bằng [Measure-Workers.ps1](tools/Measure-Workers.ps1). Từ PowerShell đã cấu hình toolchain, chạy `cargo test --release --locked -p story-audiobook-native --no-run`. Truyền đường dẫn EXE kiểm thử vừa được Cargo in vào `.\tools\Measure-Workers.ps1 -TestBinary <đường-dẫn-EXE-kiểm-thử>`. Chạy trên máy có GPU NVIDIA và model cục bộ. Xem [số đo bản thử mới nhất](ACCEPTANCE.md).

## Kết quả bước đầu trên Windows

Máy thử dùng Windows 11 Pro build 26300, Core i5-12400F, 32 GB RAM và RTX 5060 Ti. Công cụ tạo mẫu dùng FFmpeg 8.0. Rust và Cargo cùng phiên bản 1.100.1. Chạy bản release trên bản sao tạm của một dự án ba tập có 1.147.491 ký tự nguồn và khoảng 1,28 GB MP3.

- Python tạo bản sao SQLite bằng Backup API. Mã băm của nguyên tác, bản dịch tiếng Việt, waveform và cue do Python và Rust tính độc lập khớp trên 27 chương, 9.490 đoạn và 9.480 cue. Trình đọc nhận đủ 27 MP3. Mã băm từng file trong bản sao không đổi sau khi chạy. Không lưu bản sao sách vào repo.
- Với bản thử đầu tiên, đo từ lúc khởi chạy đến khi Windows trả về handle cửa sổ chính, lần đầu 993 ms, bốn lần tiếp theo 54, 88, 56 và 100 ms. Đã đọc dữ liệu để đối chiếu trước đó, không xóa cache hệ điều hành. Phép đo này chưa cho biết thời điểm chương đầu tiên tương tác được.
- Sau khi cửa sổ xuất hiện 700 ms, bộ nhớ thường trú của tiến trình là 28,9–29,0 MiB. Lần đầu kiểm tra không thấy tiến trình con hay cổng TCP lắng nghe. Số đo chỉ phản ánh trạng thái mở sách trên máy thử.

### Sau khi tách bước xác minh MP3

Đo trên bản sao cùng dự án ba tập. Đã quét dữ liệu và xác minh 27 MP3 trước khi đo, không xóa cache hệ điều hành. Trong năm lần chạy bản kiểm thử release, mỗi lần chuyển chương 40 lần, khung hình đầu tiên có văn bản xuất hiện sau 67,03–74,88 ms tính từ khi bắt đầu tạo cửa sổ Slint. Trung vị chuyển chương trong từng lần chạy là 18,40–18,96 ms và P95 là 21,39–23,74 ms. Chưa đo thời gian đến khi có thể phát audio. Trước thay đổi, một lần đo khi máy ít bận có P95 164,01 ms, tính cả thời gian chờ xác minh MP3. Khi CPU bận 100%, một lần đo bản cũ có P95 1.140,63 ms. Chưa lặp lại điều kiện tải cao đó trên bản mới.

Kiểm thử giao diện trên Windows đã mở chương dài, tua, phát MP3 ở âm lượng 0, tìm bằng chuỗi Unicode dạng tổ hợp và chuyển chương bằng bàn phím. Đã kiểm tra ảnh thư viện và trình đọc ở 640 × 420 px logic, cùng ảnh giao diện ở các mức tỷ lệ 100%, 125%, 150% và 200% bằng Slint Viewer.

Kiểm thử đã dùng clipboard cô lập của Slint để sao chép hai đoạn Unicode và mô phỏng IME gõ tạm rồi xác nhận ký tự. Đã thử khóa hai chiều với Python, phục hồi sau tiến trình thoát giữa giao dịch, lỗi sao lưu, lỗi cập nhật audio và ghi trùng phiên bản. Cần kiểm tra IME cùng clipboard thật trên Windows, chuyển màn hình có DPI khác nhau và tốc độ cuộn. Mất kết nối AI đã được thử với máy chủ giả cục bộ. Chưa kiểm tra bản cài trên máy sạch hay máy chỉ có GPU tích hợp.
