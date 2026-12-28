# Nghiệm thu Noveloud Native 0.1.0-alpha.47

## Bản sửa 47 · Ngày 19/12/2026

- **Nhật ký tạo Audio** tự hiện ở màn hình đang tạo và trong **Tác vụ**. Mỗi dòng có thời gian từ đầu nhật ký, tên sách nếu đã xác định và một mốc xử lý. Có thể thu gọn, cuộn xem lại 120 dòng mới nhất trong bộ nhớ. Ghi đoạn đầu, đoạn cuối và cập nhật cách nhau ít nhất ba giây trong cùng chương. Tiến độ MP3 từng chương tính trên cả cuốn.
- Kiểm thử hàng đợi SQLite với hai sách và sự kiện xen kẽ, chuyển tác vụ thứ hai lên trước, giới hạn số dòng và bỏ sự kiện sau khi kết thúc. Dùng máy chủ TTS giả kiểm tra trường hợp mất phản hồi, tiếp tục có xác nhận, lưu và dùng lại audio, xuất MP3, trạng thái kết thúc. Kiểm tra nhật ký không ghi câu mẫu, URL hoặc mã kết nối. Không gọi dịch vụ trả phí. Đã xem ảnh Slint với dữ liệu mẫu ở 640×420 và 1120×790.
- **Tải model** hiển thị phần trăm và dung lượng của đợt tải đang chạy, gồm model, uv hoặc hai gói PyTorch CUDA. Đặt thanh tiến độ ngoài vùng cuộn. Các bước kiểm tệp, cài thư viện, giải nén và kiểm tra giọng chuyển sang chỉ báo không có phần trăm. Đã kiểm cửa sổ thường và cửa sổ sau Setup, đổi bước, dừng, tải tiếp theo HTTP Range và ảnh mẫu ở 490×420, 650×555.
- Đã tải thật hai gói CUDA trong thư mục tạm ở môi trường dev. Ghi nhận 13.213 sự kiện tiến độ ở lớp tải, đủ 3.466.057.854 byte, xác thực SHA-256 và thử tạo giọng, tổng hợp thành công. Kiểm tra cài lại dùng môi trường sẵn có. Chạy thử EPUB tiếng Việt trên RTX 5060 Ti ở chế độ Tự động, tạo M4B 5,28 giây có hai chương và hai MP3. Không tải lại toàn bộ model OmniVoice. Chưa kiểm trên máy sạch hoặc card khác.
- Studio đạt 148 bài, 14 bài bỏ qua mặc định. Thư viện runtime đạt 20 bài, Setup đạt 13 bài. Lượt tải CUDA thật dùng bản kiểm thử trước khi thêm nhật ký. Trên bản có nhật ký, đã kiểm tra lại việc tái sử dụng CUDA, xuất Audio từ EPUB và hai trường hợp phân vai bằng hồ sơ tiếng Việt. Cả bốn bài chạy riêng đều đạt.
- Rustfmt, Clippy nghiêm ngặt cho Studio, API TTS, runtime và Setup, Slint Viewer và 58 bài kiểm tra đóng gói cơ bản đều đạt. Bản Portable khởi động 5 lần, giữ nguyên 14 tệp mẫu. Đối chiếu 434 tệp đầu vào, phiên bản 0.1.0.47 trên 5 EXE, 756 mục ZIP, mã SHA-256 và công cụ FFmpeg. Gói nội bộ chưa ký số.
- Lượt kiểm tra mở rộng dừng ở bước kiểm chữ ký do Noveloud đang chạy. Kiểm tra cập nhật thực tế từ chối trước khi đến bước này. Với giả lập không có tiến trình đang chạy, chính sách từ chối chữ ký của cả bộ cài thử và bộ cài bàn giao. Không đóng phiên người dùng hay chạy cài đặt, nâng cấp hoặc gỡ trên máy thật.
- Setup SHA-256 `21927ba37fd459e9171d20c49f94149ff1d13738a0b88dd79b1b59ca917eba4b`
- Portable SHA-256 `64328dd296c587dbb06b11c5f8783bccff684766e0f1c5ecd74dfa6c6843fe98`

## Bản sửa 46 · Ngày 19/12/2026

- Giữ quy trình cập nhật chỉ cài ứng dụng. Khi mở **Xem cài đặt Audio** từ Setup với OmniVoice CPU hợp lệ trên máy tương thích, trình quản lý chọn sẵn phần bổ sung CUDA và chờ bấm **Tải và cài đặt**. Chọn mới OmniVoice trên máy tương thích cũng chọn sẵn CUDA. Có thể bỏ chọn để cài CPU. Kiểm giao diện 650×555 và 490×420 với ảnh Slint của hai trạng thái nâng cấp và đã cài.
- Bản Windows x64 dùng PyTorch và torchaudio 2.8.0 cu128 với URL, kích thước và SHA-256 cố định. Dùng lại các gói chung từ danh sách CPU. Trình cài kiểm tra card đầu tiên do NVIDIA báo, driver từ 570.65, khả năng tính toán từ 6.1 và ít nhất 4 GiB VRAM. Chỉ kích hoạt sau khi tạo giọng và tổng hợp WAV trong thư mục tạm. Không dùng giọng cá nhân để thử cài. Kiểm tệp, trạng thái cài dở và dấu xác nhận riêng của CUDA. Có thể chọn CPU mà vẫn giữ CUDA.
- Máy thử RTX 5060 Ti 16 GB, driver 621.47. Nâng cấp từ môi trường CPU của bản 45 trong dev, giữ nguyên Python CPU và model, không tải lại model. Chạy lại lệnh cài không tạo môi trường hoặc tải thêm gói. Worker CPU vẫn nạp đủ 33 hồ sơ. Đã bỏ biến cấu hình môi trường CUDA ngoài và đối chiếu tiến trình worker với danh sách tính toán của nvidia-smi trong lúc đọc.
- Studio đạt 145 bài, 0 lỗi, 13 bài bỏ qua mặc định. Chạy riêng 3 bài GPU đạt gồm kiểm tra cài lại, tạo giọng và tổng hợp 59.520 mẫu, khôi phục tác vụ EPUB tiếng Việt ở chế độ Tự động rồi tạo M4B dài 5,28 giây có 2 chương và 2 MP3 đánh số. Thư viện runtime đạt 20 bài, Setup đạt 13 bài. Chưa thử trên máy sạch, card NVIDIA khác hoặc máy có nhiều GPU. Không chạy tác vụ hay thay đổi cài đặt của người dùng.
- Dung lượng tải theo danh sách ghim gồm 3.267.443.499 byte model, 440.083.926 byte môi trường CPU, 3.466.057.854 byte cho hai gói CUDA. Nếu không còn bộ nhớ đệm, cả môi trường CUDA cần tải 3.662.315.803 byte. Đo 13.339.727.025 byte sau cài trên máy thử, gồm cả uv, Python và cache, chỉ tính mỗi tệp có liên kết cứng một lần. Không tính sách và giọng.
- Bản nội bộ chưa ký số. Kiểm tra 432 tệp đầu vào và phiên bản Windows 0.1.0.46 trên cả 5 EXE. Đạt Rustfmt, Clippy nghiêm ngặt, Slint Viewer và 87 kiểm tra đóng gói. Bản portable mở và đóng 5 lần, 14 tệp mẫu giữ nguyên. Chưa chạy GUI cài đặt, nâng cấp hoặc gỡ trên máy sạch.
- Setup SHA-256 `99160bf218b10afc138e96b68adfcfab137c06e024349be084b61fedae2fadc2`
- Portable SHA-256 `9e048f5d66ddc4150bc6af72a86f8051414599fcd8ebc820effd477ec58b0e8e`

## Bản sửa 45 · Ngày 19/12/2026

- Danh sách nguồn chỉ có một mục **OmniVoice**. Cả `omnivoice` và `OmniVoice · Native` trong dữ liệu cũ dùng thư viện `voices` của không gian làm việc. Giữ mã giọng đã chọn và bộ nhớ đệm của thư viện cá nhân. Nếu có hai tệp phân vai cùng sách và bản đọc, ưu tiên tệp `omnivoice`, đọc tệp tên cũ khi chưa có tệp này. Không di chuyển tệp trong thư mục model.
- Studio đạt 141 bài, 0 lỗi, 11 bài bỏ qua theo cấu hình mặc định. Đã kiểm danh sách nguồn, chọn hồ sơ thứ 33, phân vai khóa, bộ nhớ đệm, tách dữ liệu dev và đường dẫn giọng của worker. Setup đạt 13 bài, gồm nhận lại model và hồ sơ ngoại tuyến.
- Chạy riêng 3 bài ngoại tuyến với OmniVoice CPU trong môi trường dev. Cho một tác vụ EPUB tiếng Việt chưa chỉ định giọng vào trạng thái Cần xử lý, đóng và mở lại hàng đợi, chọn Tiếp tục rồi xác minh M4B dài 5,28 giây có 2 chương. Xuất lại 2 MP3 đánh số với mã giọng cụ thể. Hai bài phân vai đạt với người kể tự động và người kể chọn trước. Chưa chạy tác vụ thật của người dùng.
- Kiểm tra bổ sung trên RTX 5060 Ti 16 GB, driver 621.47, PyTorch và torchaudio 2.8.0 cu128, OmniVoice 0.2.1. Bản thử riêng dùng đúng mã sản phẩm và worker của 45, chỉ điều chỉnh `render_tests.rs` trong bản sao để chọn CUDA và dữ liệu thử. Đặt `STORY_AUDIOBOOK_ROOT` và `STORY_AUDIOBOOK_OMNI_VOICES` riêng cho tiến trình thử. Chế độ tự động chọn GPU và `nvidia-smi` xác nhận tiến trình worker dùng GPU. Setup 45 vẫn chỉ cài PyTorch CPU. Chưa thử GPU qua giao diện bản cài.
- Đạt 5/5 bài CUDA chọn lọc. Bộ đọc nhận 33 hồ sơ tiếng Việt với 165 mã giọng và biến thể. Hồ sơ thứ 33 tạo WAV mono 24 kHz dài 2,64 giây, không có mẫu chạm ngưỡng cắt. Đạt hai bài phân vai với phản hồi AI giả và một bài tạo giọng rồi tổng hợp. Tác vụ EPUB tiếng Việt tiếp tục với giọng tự chọn, xuất M4B 5,28 giây có 2 chương và 2 MP3 đánh số khi chỉ định giọng. Thời gian lần lượt 49,50 giây và 86,93 giây gồm khởi động worker và đóng gói. Chưa đo tốc độ đọc toàn cuốn.
- Đối chiếu 430 tệp đầu vào. Kiểm phiên bản Windows 0.1.0.45 của 5 EXE, manifest, SHA-256, FFmpeg và FFprobe. Đạt 87 bài đóng gói, mở và đóng bản portable 5 lần, 14 tệp mẫu giữ nguyên. Chưa cài, nâng cấp hoặc gỡ trên Windows sạch. Bản nội bộ chưa ký số.
- Setup SHA-256 `a3b5eb11bf8dd7b64cc207fe69d368371645cd660c9b46fcf034f02caf29f680`
- Portable SHA-256 `152ef5b7cd4daf3bba90ab21c122811b03521046f8a53e1ffb4d283aa89ca221`

## Bản sửa 44 · Ngày 18/12/2026

- Khi đổi định dạng, thành phần Production cũ từng xóa đường dẫn dù không hiển thị. Đã bỏ liên kết thừa. Nếu ô xuất trống, Rust dùng thư mục trong Cài đặt và vẫn từ chối đường dẫn tương đối. Đối chiếu ảnh Slint với cùng đầu vào M4B và MP3 xác nhận ô thư mục giữ nguyên đường dẫn.
- Studio đạt 140 bài, 0 lỗi, 11 bài bỏ qua theo cấu hình mặc định. Bài hồi quy kiểm tra thư mục mặc định và thư mục riêng qua M4B, MP3, MP3 theo chương và FLAC. Bài EPUB với TTS giả kiểm tra tệp thật dưới Audiobooks khi ô xuất trống. Chạy lại hai bài này ba lần liên tiếp đều đạt sau khi sửa chế độ đọc socket của máy chủ giả trên Windows. Rustfmt và Slint Viewer đạt.
- Đã kiểm 430 tệp đầu vào, manifest, phiên bản Windows 0.1.0.44, công cụ âm thanh và SHA-256 của Setup, ZIP. Bản portable mở/đóng 5 lần với 14 tệp mẫu giữ nguyên. Đạt 58 bài đóng gói cơ bản. Lượt mở rộng biên dịch được Setup thử, sau đó dừng vì có phiên Noveloud đang mở nên trình cập nhật từ chối trước bước kiểm tra chữ ký. Thử riêng chính sách với giả định ứng dụng đã đóng và thông tin tệp thật xác nhận cả hai bộ cài chưa ký đều bị chặn cập nhật. Chưa cài, nâng cấp hoặc gỡ trên máy thật.
- Setup SHA-256 `c9f84b08678d8f5196c4a6b90e66efae2fbeba2ed7325c98a070c8c93e0d0b4c`
- Portable SHA-256 `288e6ffffea66ddf799a91ae1bbf1405014b51365f0b41ec07e2f2fc1d95e732`

## Bản thử 43 · Ngày 18/12/2026

Gói Windows x64 nội bộ chưa ký. [Kế hoạch T01–T22](../docs/noveloud-43/03-ke-hoach.md) vẫn là danh sách tiêu chí cần kiểm tra đầy đủ. Các số sau thuộc từng lượt chạy, có phần trùng nhau.

| Phạm vi | Kết quả |
|---|---|
| Studio, Slint testing backend | 139 đạt, 11 bỏ qua theo cấu hình mặc định sau khi tách hai bài phân vai. Gồm chuyển mục API, xóa giá trị nhập tạm, lọc giọng, tạo tác vụ con từ bản dịch sửa tay và thay giọng cùng kết nối. |
| Workspace trừ ứng dụng và Setup | 312 đạt, 21 bỏ qua. Trong đó 52 bài thư viện TTS và 4 bài tích hợp danh mục đạt. |
| Hàng đợi và thiết lập ứng dụng | Biên dịch trực tiếp với rustc và thư viện Cargo của bản dev. 12 bài hàng đợi, 9 bài thư viện đều đạt. Có lỗi ghi giả lập khi tạo tác vụ con và đóng/mở lại trước khi chạy. |
| Setup | 12 đạt, 1 bỏ qua. Chạy riêng 15 bài đạt, gồm bài nhận diện OmniVoice CPU đã có và 14 bài lưu trữ trên thư viện mẫu. |
| Công cụ âm thanh | 9 bài tích hợp xuất âm thanh đạt. Chạy riêng bài kiểm tra cặp FFmpeg/FFprobe theo SHA-256 và codec trong bản ghim LGPL. |
| Đóng gói và mở thử | 87 bài đóng gói, 72 bài cập nhật portable bằng dữ liệu giả đạt. 5 lượt mở/đóng Studio từ ZIP đã giải nén, không tiến trình con hoặc cổng TCP lắng nghe, 14 tệp thư viện mẫu khớp sau thử. Chỉ chạy phần demo và MCP của kịch bản portable. Bỏ qua cửa sổ quản lý model vì cửa sổ này đọc thư mục cài hiện hành. |
| Kiểm tra mã và giao diện | Rustfmt, Clippy với -D warnings cho Studio và thư viện TTS, kiểm tra Slint, Ruff cho hai kịch bản Setup và 3 bài worker đạt. Xem 16 ảnh Slint tại 1120 × 790 và 640 × 420. Ở chiều cao thấp, cuộn vùng Cài đặt để xem hết các nút cuối biểu mẫu TTS. |

### Bằng chứng và giới hạn

- Chạy lại bài EPUB qua API bằng tệp thực thi kiểm thử của Studio với PATH trống, không đặt biến Python, CUDA hoặc công cụ âm thanh. Cặp FFmpeg và FFprobe nằm cạnh tệp kiểm thử trong thư mục ffmpeg lấy từ payload. Bài kiểm thử hoàn thành trong 53,14 giây.
- Chạy thêm OmniVoice CPU ngoại tuyến. M4B dài 5,28 giây có hai chương, xuất thêm hai MP3. Dữ liệu giả phân vai cũ trả hai vai kể cả khi người kể đã được chọn trước. Sau khi tách thành hai kịch bản, cả chế độ AI tự chọn lẫn giữ giọng người kể đã chọn đều đạt. Kiểm tra ngôi thứ nhất dùng giọng nhân vật và không đưa định danh giọng riêng vào yêu cầu AI.
- Dịch vụ giả nhận từng phần văn bản tổng hợp. Kết nối không tạo Audio. EPUB hai chương mất phản hồi ở lần gửi thứ hai, Tiếp tục không gửi lại. Xác nhận đúng lần gửi cho phép hoàn thành M4B. Xuất hai MP3 ở 1,1× từ cache không gọi thêm TTS. Mẫu nghe thử bị mất phản hồi cũng chờ xác nhận. Thử MiniMax mất mạng khi truy vấn và tải, URL tải hết hạn, phục hồi đúng ID sau khi mở lại. Không gọi dịch vụ trả phí.
- Giới hạn được chia sẻ trong một tiến trình theo dịch vụ và địa chỉ máy chủ. Các dự án khác nhau trên cùng máy chủ có thể phải chờ nhau. Ngưỡng chia đoạn dùng số byte UTF-8 bảo thủ. Chưa kiểm hạn mức theo gói thật, độ chính xác đọc nguyên văn, mức âm lượng nghe cả cuốn, giọng riêng theo tài khoản hoặc khả năng tương thích từng model thương mại.
- Chưa nghiệm thu đủ 30 hành trình giao diện, thao tác Narrator, IME, mọi DPI, kết nối thật, các biến thể thay giọng giữa cuốn nhiều vai, hoặc vòng cài mới, nâng cấp và gỡ trên máy Windows sạch. Nhóm bài bỏ qua mặc định còn có OCR, mẫu sách, Windows Credential Manager, môi trường Python và các model/thiết bị chuyên biệt. Không thay đổi bản cài đang dùng.
- ZIP có 756 mục. Đã xác minh 430 tệp đầu vào, phiên bản 0.1.0.43 của 5 EXE, manifest, checksum và bản ghim công cụ âm thanh. Chưa cấp phép phát hành công khai. 50 trong số 426 mục danh mục phụ thuộc cần rà soát, cùng nghĩa vụ cung cấp mã nguồn, thông báo giấy phép và codec của FFmpeg.

### Đối chiếu mã nguồn

Gói 43 được tạo trước lần tách dữ liệu kiểm thử phân vai và hai thay đổi theo Clippy. So với danh sách đầu vào `source.sha256`, bản mã đã kiểm tra sau cùng khác đúng ba tệp. `render_tests.rs` bổ sung tình huống người kể chọn trước. `jobs/api.rs` kiểm tra số byte chẵn bằng `is_multiple_of(2)`. `studio.rs` gộp điều kiện xử lý lỗi lệnh TTS. Hai thay đổi sau giữ nguyên hành vi. Danh sách `verified-source.sha256` dùng đối chiếu mã sau rà soát. Không dùng mã SHA-256 của phiên bản sau rà soát để xác minh lại bản dựng ban đầu.

### SHA-256 bộ cài nội bộ

- Setup · `6e9d6d34ad93c8e57e26988b8f376065de6d3141a58d8f0d34ec056bb90183ee`
- Portable · `15628a1649f8c90caf5ca284dab80ba48537718a6a628a717872c3158803f4e3`
- Danh sách tệp đầu vào · `32d05815cd09c9d7c5292d061f6ae18436978b9e2c85cb4952aa57ffc2ecec67`

## Bản sửa 42 · Ngày 18/12/2026

- Tái hiện thao tác xóa cuốn cuối bị từ chối sau khi tác vụ đã dừng và cần xử lý. Sau khi sửa, xác nhận xóa loại bỏ cuốn sách, lịch sử tác vụ của riêng sách đó và các checkpoint hàng đợi. Quét lại không làm sách xuất hiện trở lại. Tệp gốc vẫn còn. Thử từ chối khi tác vụ còn chạy và khôi phục hàng đợi khi thao tác tệp bị từ chối.
- Đã bỏ mục chọn giọng mặc định trong Cài đặt. Thử hai hồ sơ giả tiếng Việt và tiếng Anh, lọc theo vi-VN, en và ja. Trường hợp ja không có kết quả. Kiểm tra EPUB trong lô thay đổi ngôn ngữ và bỏ ID giọng của cuốn trước. Ô giọng của từng sách vẫn cho chọn trong các giọng tương thích.
- Bộ kiểm thử ứng dụng đạt 136 bài, 0 lỗi, 10 bài bỏ qua theo cấu hình mặc định. Bảy kiểm thử tích hợp liên quan đến giao diện, hàng đợi và ngôn ngữ đều đạt. Chạy riêng 11 bài queue và 9 bài thư viện ứng dụng, tất cả đều đạt. Không dùng sách hoặc cơ sở dữ liệu của bản cài để kiểm thử. Kiểm tra giao diện bằng Slint testing backend và Slint Viewer.

## Bản sửa 41 · Ngày 18/12/2026

Ứng dụng chính đạt 133 bài, 0 lỗi. Có 10 bài bỏ qua theo cấu hình mặc định, gồm kiểm thử thiết bị, model và hành trình trên desktop. Thư viện dùng dữ liệu dev tách biệt. Các tình huống tương tác dùng backend kiểm thử Slint.

- Bấm trực tiếp **Quản lý thư viện giọng** trên màn hình Nhiều giọng trước khi sửa khiến ứng dụng ở lại trang Tạo Audio và chuyển sang trạng thái bận. Sau khi sửa, thư viện mở ngay, nút Quay lại giữ sách và chế độ đọc. Mở qua Cài đặt vẫn quay về mục Audio.
- Với 33 hồ sơ tổng hợp tại 1360×790, chiều cao nội dung cuộn tăng từ 443 lên 2.750 px. Đã cuộn bằng chuột đến hồ sơ cuối, thử Home và End, dùng End và Enter để chọn đúng giọng thứ 33 trong ô chọn giọng.
- Kiểm trang Giới thiệu ở 640×420 và 1360×790. Đã bỏ nút Model đã cài, giữ Quản lý model ở Audio.
- Chạy lại bằng `cargo test --offline --locked -p story-audiobook-native --bin story-audiobook-native -- ui40_tabs_missing long_voice_lists about_has` trong môi trường dev có fixture tham chiếu Python.

## Bản thử 40 · Ngày 17/12/2026

Giao diện và phạm vi bám theo [bản duyệt thiết kế 02](../docs/noveloud-40/README.md). Các mục bên dưới ghi lại bằng chứng thực thi. [Checklist 40](../docs/noveloud-40/03-ke-hoach.md) vẫn phân biệt kiểm tra kỹ thuật và nghiệm thu của người dùng.

| Phạm vi | Kết quả | Giới hạn |
|---|---|---|
| Ứng dụng chính | 131 đạt trong mỗi cấu hình. Release bỏ qua 9 bài. Debug bỏ qua 10 bài sau khi bổ sung tình huống phân vai có model. Lượt kiểm 10 tình huống UI có thử nhập EPUB 19 MB. Có 64 ảnh, gồm Tạo Audio và Thư viện ở 14 ngôn ngữ. | Slint testing backend và ảnh render. Chưa thử thủ công mọi trạng thái, Narrator, IME thật và DPI vật lý. |
| Hàng đợi và cài đặt | 19 đạt, gồm khóa phiên, lưu thay đổi phân vai, checkpoint, tạm dừng khi thoát và ngăn tự gửi lại. | Chưa đo mức sử dụng RAM khi tổng hợp hai sách dài cùng lúc. |
| Workspace ngoài ứng dụng chính | 263 đạt, 21 bỏ qua theo mặc định. Chạy lại riêng 15 bài đạt, gồm SQLite đầy, WAL, khóa tệp, backup, khôi phục, dữ liệu cũ và dùng lại OmniVoice. | Còn 6 bài phụ thuộc môi trường hoặc trình trợ giúp. |
| Âm thanh | Lượt cuối dùng hồ sơ tạm tạo từ mẫu xem trước trong dev. FFprobe và giải mã kiểm tra M4B 5,28 giây có hai chương và hai MP3 đánh số. Đã thử lưu hàng đợi qua lần mở lại. | Hai bài kiểm mất 316,53 giây trên OmniVoice CPU khi máy có tải biên dịch. Chưa đo máy nhàn rỗi và GPU. |
| Phân vai | Chạy riêng với hai hồ sơ dev và máy chủ giả. Hai chương đổi từ ngôi thứ ba sang ngôi thứ nhất. Năm yêu cầu gồm khảo sát, phân tích hai chương và hai lần chọn giọng. Kiểm thiếu vai chính, khóa giọng, bổ sung và cấu hình xuất. | Chưa nghe kết quả nhiều giọng hoặc đối chiếu phân vai trên toàn cuốn. |
| Khôi phục | Hai bài chuyển dữ liệu đạt với thư viện tổng hợp, schema v8/v11/v12, sửa tay và trạng thái chưa rõ kết quả. Thử hủy khi công bố và khôi phục dữ liệu 330.000 ký tự. | Chưa nâng cấp trên bản sao máy người dùng. |
| Dịch trực tiếp | 10 kiểm thử Rust và 3 kiểm thử tích hợp Slint trong nhóm ứng dụng. Có chương 128, ảnh, thuật ngữ khóa, gộp và bỏ đoạn, sửa tay, xuất lại, gián đoạn, lỗi HTTP và phản hồi chưa rõ. | EPUB tổng hợp và máy chủ loopback. Không dùng dịch vụ trả phí. Chưa đánh giá chất lượng dịch và phân vai trên sách thật. |
| Cài đặt và gỡ | Kiểm fixture Inno, cài app-only, chế độ im lặng, shortcut, đường dẫn, sửa chữa, hủy, giữ dữ liệu và ngăn gỡ sai thư mục. 70 kiểm tra đóng gói, 65 kiểm tra cập nhật portable và 13 kiểm tra Setup đạt. | Chưa thử nâng cấp cài đặt trên Windows sạch. Gói nội bộ chưa ký, chưa duyệt phát hành công khai. |

### Tái hiện trong môi trường riêng

Windows 11 x64, Rust GNU 1.100.1, Slint 1.19.1, FFmpeg 8.0. Cây đóng gói không chứa cấu hình Cargo của dev. SHA-256 của danh sách 388 tệp mã, kiểm thử và đóng gói là `ac49411fff25231285f66b768d0c5e1fd4d69d1ac218d06bdad6869ddd511b15`. Danh sách dùng UTF-8, mỗi dòng gồm SHA-256, hai dấu cách, đường dẫn tương đối dạng POSIX và LF, sắp xếp theo đường dẫn. Sau khi biên dịch, hai tệp kiểm thử được cập nhật, dòng trống trong `studio.slint` và kiểu xuống dòng trong `setup-locales.json` được chuẩn hóa. Nội dung JSON và mã Slint sau khi loại khoảng trắng vẫn khớp. Bản kê `source.sha256` đi cùng gói nội bộ ghi nhận cây đã chuẩn hóa.

- Trong môi trường dev, chạy `Build-Dev.cmd test` rồi `Build-Dev.cmd`. Kiểm cửa sổ mở, phản hồi và thoát mã 0 qua `Noveloud-Dev.cmd`.
- Dùng fixture tham chiếu Python biệt lập cho `cargo test --offline --locked --workspace --no-fail-fast`. Các lượt đo chia riêng crate ứng dụng, thư viện, queue, migration và phần workspace còn lại. Tạo thư viện thử bằng `tools/make_demo.py` và đặt `READER_DEMO` khi chạy các bài storage cần dữ liệu mẫu.
- Với OmniVoice CPU trong dev, chạy riêng `queue_epub` và `ensemble_local_profiles` trên binary kiểm thử ứng dụng với `--include-ignored --test-threads=1`. Không cộng các lượt chạy lại vào kết quả mặc định.
- Dùng `packaging/Verify-Packages.ps1 -PackageDirectory target/packaging/m6-internal-40` để kiểm bản sao đã bàn giao. Kết quả nằm ở `verification.log` trong cùng thư mục. ZIP có 725 mục. Năm EXE có phiên bản Windows 0.1.0.40. Có 49 trong 414 gói phụ thuộc cần xét giấy phép trước khi phân phối ra ngoài.

## Bản 39 và các mốc trước

**Quyết định hiện tại** · Dùng bản Windows x64 để thử nội bộ trên dữ liệu riêng. Chưa phát hành công khai.

[Hướng dẫn chạy](README.md) · [Kế hoạch gốc](../docs/KE_HOACH_CHUYEN_DOI_NATIVE.md) · [Mốc đo WebApp](WEB_BASELINE.md) · [Đóng gói](packaging/README.md)

## Đối chiếu từng mốc

| Mốc | Đã kiểm chứng | Điều kiện còn mở |
|---|---|---|
| M0 | Windows 11 x64, Rust 1.100.1 GNU, GCC 16.2.0, Slint 1.19.1, FFmpeg 8.0. Tạo lại dữ liệu giả v8/v11/v12, nhiều tập, bản chính khác bản đang dùng, bản sửa, khóa giọng, trạng thái đã xong và chưa chắc chắn. Đã đo riêng RAM trình duyệt và backend. | Máy này chỉ cài target GNU. Chưa xác minh Windows SDK và MSVC. Không có iGPU để đối chiếu. Hai kiểm thử symlink Python thiếu quyền. |
| M1 | Đọc và so sánh, lọc Unicode, chọn văn bản, phím tắt, chương 320.000 ký tự, MP3, waveform, cue, tua, dấu trang và phát riêng một đoạn có chỉ mục. Trên bản sao lớn, 27 chương, 9.490 đoạn, 9.480 cue và 27 MP3 khớp. Có ảnh ở 100–200% DPI. | Cần máy nhiều màn hình, IME và clipboard Windows thật, trình đọc màn hình và đo tải kéo dài. Đã đo riêng trường hợp tranh một CPU logic. Đã thử IME mô phỏng và clipboard cô lập. Chưa phát theo câu từ MP3 tổng hợp. |
| M2 | Nhập EPUB, PDF lớp chữ và TXT, đọc lại bằng Python, lưu bìa EPUB, phiên bản dự án và tập, thêm tập từ 12 đuôi tệp văn bản và sách trên dữ liệu Native, từ chối ghi nhầm ID, khóa chéo, bản sửa cũ, liên kết cứng, rollback, phục hồi WAL trên bản sao. Sao lưu đầy đủ, khôi phục riêng, nâng v8/v11 lên v12. | Giới hạn ghi ở sách Native có dấu nhận diện, bản làm việc đã chuyển và Lighthouse. Giữ thư viện Python gốc chỉ đọc. Đã kiểm tra rollback khi SQLite trả `SQLITE_FULL`. Cần đối chiếu schema khác, tệp PDF phức tạp, mất điện và đầy ổ thật. Lighthouse chỉ thêm TXT. Đã thử OCR tiếng Anh cho ảnh và PDF quét. Chưa đối chiếu OCR tiếng Việt. |
| M3 | Worker JSONL cục bộ, eSpeak NG và VieNeu CPU, VieNeu CUDA, OmniVoice CPU và CUDA, tạo và lưu trữ giọng trong kho tạm. Kiểm tra khóa worker, phân vai tạm, phân vai đã lưu và tham chiếu SQLite. Đã đối chiếu kana thật với pykakasi và mã giọng Unicode với Python. Có tái sử dụng WAV, ghép MP3/M4B có chương, bìa và khoảng nghỉ. Kiểm tra bằng FFprobe và giải mã. | Đã đọc 48 câu liên tiếp trên CPU với cả Kokoro và Supertonic. Cần nghe duyệt phát âm và cảm xúc, thử lỗi GPU thật, đo dung lượng và VRAM. Tự chọn biến thể cảm xúc hiện chỉ áp dụng cho OmniVoice khi có mẫu phù hợp. |
| M4 | Máy chủ giả cục bộ cho HTTP/SSE, giới hạn 131072, ghi ý định trước gửi, mất kết nối, mở lại, phê duyệt gửi lại đúng một lần và nhóm dịch tối đa 50 đoạn. Quét chung nhiều chương, chia phần theo ngân sách 96 KiB, giữ POV, bí danh, vai và thứ tự. Phân biệt lần thử, lần chắc chắn đã gửi và tình trạng chưa xác định. Chạy riêng phân tích, tiếp tục, chạy lại từ dịch, phân tích hoặc từ đầu. Đã khôi phục nhật ký và dùng lại biên nhận khi máy chủ không còn chạy. Đã kiểm tra checkpoint Python v11/v12 ở chế độ chỉ đọc. Bản 27 sửa được lỗi dấu phẩy cục bộ và lỗi vai trên bản nháp Native sau xác nhận. | Đã kiểm tra sửa bằng chứng theo từng dòng, dịch song song hai chương, tiếp tục từng nhóm trên bản sao Python bằng máy chủ giả và vòng đời khóa Windows thử nghiệm. Đã thử chọn bên cho tối đa bốn ranh giới lời kể và lời thoại trên bản nháp Native. Bản 32 có thể kiểm tra lại bản nháp dịch Python đang chờ ngay sau các nhóm hợp lệ. Còn thiếu sửa bản nháp phân tích Python, đối chiếu lịch sử sản xuất đầy đủ, giới hạn token và mức cache thực của nhà cung cấp. |
| M5 | 14 ngôn ngữ giao diện, nhập/khôi phục/xuất chữ với 14 mã. Có hành trình giả lập AI → VieNeu thật → M4B, hủy, tạm dừng, tiếp tục, sửa câu và trở lại phiên bản trước. Named pipe theo tài khoản, metadata mặc định và quyền đọc nội dung riêng. | Reader có bố cục bốn cột khi đủ rộng. Cột phải cho phép đổi giọng theo vai. Thông số sản xuất, khóa và mở khóa phân vai nằm ở trang Sản xuất. MCP có quyền riêng để tạm dừng, tiếp tục và yêu cầu tạo audio cục bộ sau xác nhận. Thiếu nghiệm thu khác tài khoản, từ máy khác, Explorer khởi động lại, menu khay thật, luồng đầy đủ trên máy sạch và kiểm duyệt chất lượng giọng. |
| M6 | Biên dịch Inno Setup theo người dùng, tạo ZIP, so khớp bản phát hành với ZIP, chặn bản chưa ký, kiểm thử thay thế và rollback có chữ ký giả lập. Có mẫu nghe kèm. Có lựa chọn nhiều model trong EXE, cửa sổ cài bổ sung và môi trường Python CPU riêng. Xác minh tệp cục bộ, thử tải thật và thử sửa gói hỏng với máy chủ giả. | Thiếu quyền phân phối, chữ ký thật, manifest runtime độc lập và máy sạch. Chưa chạy bộ cài trên máy chính, chưa phát hành beta, cập nhật trực tuyến, đưa lên GitHub Releases hay ngừng WebApp. |

## Khác biệt với Studio Web

| Nguồn đối chiếu | Hành vi của bản Native | Phần chưa tương đương |
|---|---|---|
| `web/service.py` | Luồng nền Rust, tiến độ và khóa dự án, cấu hình cục bộ, chọn thư viện và bản đọc | Chưa nhập toàn bộ tùy chọn web và registry. Chưa điều phối nhiều dự án đồng thời. |
| `web/studio_editing.py` | Sửa, giữ hoặc dùng lại bản dịch máy ở bản dịch Native vừa phân tích. Sao lưu trước ghi, chỉ vô hiệu hóa audio liên quan. Có phân vai lưu riêng, nghe thử đoạn và sửa tên, bí danh, giới tính, đặc điểm của nhân vật trên bản phân tích Native. Có gộp sau xác nhận, sửa lời thoại, POV, cảm xúc và khoảng nghỉ cuối đoạn. | Có xưng hô theo cảnh nhiều đoạn, chỉnh khoảng nghỉ tại ranh giới cụm đọc và gợi ý giọng AI cho vai trống. Chưa hỗ trợ tự đặt mốc nghỉ giữa hai ký tự tùy ý ngoài vị trí chia cụm. Chưa giải quyết hết nhập nhằng hoặc tự đề xuất quy tắc xưng hô. |
| `web/pipeline_state.py`, `web/production.py` | Nhật ký Native tách theo sách, ngôn ngữ, lần sản xuất và đơn vị. Lần chạy lại kế thừa chỉ đọc biên nhận đầu vào. Công việc chưa hoàn tất phải tiếp tục trước khi tạo lượt chạy lại. | Tạo sách riêng từ nguồn đã chọn. Các sửa đổi của sách trước vẫn ở đó. Bản 26 có thể chép bản dịch sửa tay khớp nguồn sang sách mới. Có thể nạp nguồn nhiều tập, chép phân vai, quy tắc đã duyệt và giọng đã lưu. Đã chuyển ngôi kể toàn chương có dấu sửa tay trên sách Native. Từ bản 31 có thể chép cảm xúc đã đánh dấu sửa tay và khoảng nghỉ kèm kiểm tra nội dung. Lịch sử Native nhóm theo mã sách, bản ngôn ngữ và lần chạy, tách khỏi `token-usage.db`. Đã thử nhóm 101 yêu cầu và kiểm tra không cộng lặp cache hoặc suy luận. |
| `web/m4b_export.py` | Chương, một tập hoặc toàn bộ chương đã chọn, xuất đích mới, ghép MP3 đã xác minh, kiểm tra audio trước khi công bố | Bản MP3 chương mới được lập chỉ mục riêng. Lưu trữ MP3 ghép theo biên nhận WebApp áp dụng trên dữ liệu mẫu và bản làm việc đã chuyển khi tệp và mã băm khớp. |
| `mcp_server.py` | `reader-mcp.exe` giao tiếp qua stdio và named pipe. Người dùng phải bật trong Studio. Đọc nội dung cần cả quyền trong Studio và `--allow-text`. Có kiểm tra sách, phiên bản, bản đọc và mã sửa đổi khi phân trang. | `pause_job` và `resume_job` yêu cầu đúng mã tác vụ đang chạy. `run_project` chỉ cho tạo hoặc ghép audio sau xác nhận trong Studio. Chưa lưu đủ thời gian mạng từng chặng. Không dùng adapter để xác nhận phí hoặc gửi lại yêu cầu. |

## Điều kiện trước khi phát hành

1. Hoàn tất [đánh giá quyền phân phối](packaging/LICENSE-REVIEW.md) cho mã dự án, Slint, công cụ build, Inno Setup, FFmpeg, model, mẫu giọng và phụ thuộc. Danh sách Cargo chỉ ghi nhận khai báo giấy phép.
2. Chốt [manifest và nguồn runtime](crates/runtime/MANIFEST_AND_LICENSING_GAPS.md) cho Python x64, wheel CPU/CUDA, worker và FFmpeg/FFprobe. Tệp model khớp chưa xác nhận toàn bộ môi trường chạy. Studio đã bật cửa sổ cài model CPU. Cần rà soát nguồn tải phụ thuộc, cấp phép và thử trên máy sạch trước khi phát hành.
3. Ký EXE, adapter, bộ cài và metadata cập nhật. Thử cài, sửa, nâng, hạ, gỡ, khóa khi ứng dụng chạy và quay lui trên máy Windows sạch. Bản thử cập nhật chỉ phục hồi thư mục ứng dụng. Thư viện và nhật ký cần bản sao riêng.
4. Trên bản sao có quyền thử nghiệm, đối chiếu hai chiều ID, bản sửa, phân vai, công việc đã trả phí, audio, token và API chưa rõ kết quả. Không dùng bản sao lưu cũ để gửi lại nếu chưa đối soát công việc phát sinh sau đó.

## Xưởng sách · 0.1.0-alpha.39

Áp dụng trang Figma 69:2597 cho Studio, quản lý giọng, Setup và trình gỡ. Dùng dữ liệu thực của phiên làm việc cho tên sách, số chương, trạng thái giọng và dự toán. Màn hình hẹp thu gọn thanh điều hướng. Công cụ giọng và các lệnh biên tập vẫn có thể mở khi cần. Trình xuất nhanh xử lý toàn sách. Để giới hạn chương hoặc tập, chọn phạm vi trong Studio.

- Bộ kiểm thử ứng dụng ở cấu hình release đạt 103 bài. Trong 8 bài được đánh dấu chạy riêng, bài tạo và tổng hợp bằng OmniVoice CPU đã đạt trên môi trường dev. Bảy bài còn lại cần tải model, eSpeak, VieNeu, CUDA hoặc phiên desktop với thư viện thử. Không gửi yêu cầu trả phí.
- Thư viện thử gồm các trường hợp 0, 1 và 100 sách. Kiểm tra chọn ngôn ngữ giao diện, tìm kiếm, khôi phục vị trí nghe, sửa vai đã đổi tên, lưu bản dịch, chọn tệp và xác nhận chi phí. Kiểm tra 14 ngôn ngữ trên phần mềm kết xuất của Slint. Kiểm tra cả điều kiện ngăn gửi khi chưa xác nhận và bấm hai lần.
- Kiểm tra bộ nhập đạt 13 bài. Bỏ qua OCR Windows riêng và mẫu MOBI ngoài dự án. Bổ sung kiểm tra khai báo NCX công khai của EPUB 2 và từ chối DTD khác hoặc khai báo thực thể. Bài `drop_book_choose_read_and_reopen` dùng biến READER_EPUB_FIXTURE để kiểm tra một bản sao EPUB qua sự kiện thả tệp, chọn đọc và mở lại thư viện. Khi không đặt biến, bài dùng TXT tổng hợp. Chưa thử kéo chuột thật từ Explorer.
- Setup đạt 12 bài mặc định và 1 bài kiểm tra OmniVoice ngoại tuyến. Kịch bản Slint và Inno dùng thư mục tạm, bộ ghi tham số và khóa đăng ký thử riêng. Kiểm tra cài không kèm model, chọn nhiều bộ giọng, ngắt, thử lại, hủy, quay lại bước chọn khi gỡ, giữ dữ liệu và từ chối tệp trợ giúp sai mã băm.
- Chưa nghiệm thu trên Windows sạch, chưa rà soát thủ công từng ảnh trong 84 khung với người dùng. Không dùng bản dev để phân phối. Mốc dưới đây ghi kết quả của bộ cài 38.

## Setup · m6-internal-38

**Windows x64 GNU · 0.1.0-alpha.38 · 0.1.0.38**. Các bản 33 và 37b dùng cùng số Windows 0.1.0.1. Setup hiển thị số đã đăng ký, tự chuyển sang cập nhật tại chỗ và không chọn model nào. Cùng số mở bảo trì. Số mới hơn hoặc không xác minh được sẽ chặn cài. Chọn bản nâng cấp theo số, không so sánh chuỗi.

| Tệp | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.38-internal-setup.exe` | 53479424 | `4c3e44979dcaef144679daa163ff2611567b7612db997cff5d905c87ccca0400` |
| `payload/Noveloud.exe` | 92977671 | `08ea77ce9b08a9425fd5041007e84764af0dfc3b9512f18ac0d47ae23b51dc3d` |
| `payload/reader-mcp.exe` | 3029676 | `e757a0e4018a41f3f6be9167b9d107a45b769ce9f0bb9e232a70d579559504ea` |
| `engine.private/install.exe` | 27145345 | `1e6d9b7b7bd4719d029b6de014bb64b3eab4994360d7b3ca785d92c37d85f773` |
| `engine.private/wizard.exe` | 21756416 | `1e2f1420d89d66baaec6e01690c08481b88a56821fd208e5c420e0809db17c82` |
| `Noveloud-0.1.0-alpha.38-internal-portable.zip` | 100809157 | `731e9403c9dc43c56fe55c7d35030080ea0159306f4510d8d942088f0d10094d` |

- Kiểm tra đường dẫn, chế độ, thao tác và dự toán trong 12 bài thử Setup. Chạy riêng bài thử thứ 13 trên bản sao OmniVoice ngoại tuyến, kết quả 33 hồ sơ giọng, model sẵn sàng, 0 MB. Các ảnh cửa sổ thử nằm trong `Source/target/setup38` của môi trường dev.
- `packaging/check_setup.py` chạy Slint và Inno với chương trình ghi tham số trong thư mục tạm. Đạt cài tự động, cài riêng ứng dụng không gọi TTS, thư mục có dữ liệu, chặn junction và chọn giọng qua giao diện tiếng Việt, Anh, Nhật. Đạt 69 kiểm tra đóng gói với `-CompileInstaller` và 65 kiểm tra cập nhật portable. Đạt 15 bài thử cục bộ về cài model, chọn giọng và tiến trình TTS cùng 3 bài thử môi trường dev và thư viện. Không bật bài tải model trực tuyến.
- Xác minh 725 mục ZIP, SHA-256 và số phiên bản Windows của năm tệp EXE. Gói dùng thư mục build tách khỏi cấu hình dev. Các tệp riêng của Inno chỉ nằm tại nơi đóng gói. Chưa ký số, không tự cập nhật hoặc phát hành công khai.
- Chưa chạy nâng cấp, hạ cấp hay gỡ bản cài thật. Cần thử trên máy Windows sạch và máy có bản cũ trước khi phát hành. Số MB của phần cần sửa là dự toán, có thể thay đổi khi dùng bộ nhớ đệm hoặc tải tiếp.

## Studio · m6-internal-37b

**Windows x64 GNU · 0.1.0-alpha.1 · bản thử nội bộ chưa ký.** Mốc 37b được lưu để đối chiếu. Bản 37 là gói trung gian, dùng cùng EXE nhưng còn mô tả cũ về phông chữ trong tài liệu đóng gói.

| Tệp trong `target/packaging/m6-internal-37b/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 50.214.912 | `d5babf4ae8b12aa656bb49bb49e08b08bca8254e694cabca36fd2dcf6d25fd1e` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 100.513.572 | `2c01709b643a169826c345ff143b6a13362f8bf7f2fc2f6f9c91027493769b40` |
| `payload/Noveloud.exe` | 92.680.312 | `74b4642ab5c1d58d991b2b19c81405bfafb7432ffad355cbc3f5850c52afe3df` |
| `payload/reader-mcp.exe` | 3.031.715 | `cb24f2414366db22e70661056dd14e61fef93d95fb051fa61204b8b02088fdd2` |
| `engine.private/wizard.exe` | 21.739.008 | `a44df0d2206ae224f4a82f01272c73810f1cb515f4699b4a569af829fe01e70f` |
| `engine.private/install.exe` | 27.123.505 | `8317cb176a00aeea95a1175adef6ae3a606ffc830b64c3805fe7ace04421f89b` |

- **Khởi động và thư viện** · Studio dùng đường dẫn được chỉ định, thư viện đã lưu hoặc thư mục `Books` của Noveloud. Nếu chưa có sách, ứng dụng không tự tìm trong Documents. Bỏ quy trình chuyển thư viện trong Cài đặt. Thư viện ngoài vẫn mở được ở chế độ chỉ đọc. Bản sao đã có vẫn mở được từ **Thư viện đã lưu**.
- **Dịch và lịch sử** · Bỏ các nút kiểm tra biên nhận của dự án ngoài, dịch tiếp theo nhóm và điền lại bản dịch trên bản sao. Trong Cài đặt còn hai mục **Token theo lần sản xuất** và **Các lần gửi AI**. Vẫn đọc các nhật ký đã lưu để đối soát chi phí. Cảnh báo thay hoặc xóa khóa Windows áp dụng cho mọi ứng dụng dùng chung khóa. Không thay đổi cách lưu khóa, dữ liệu sách, quyền gửi hay cơ chế xác nhận trước khi tính phí.
- **Tương thích** · Đã thử mở thư viện ngoài, kiểm tra lệnh chuyển cũ không tạo bản sao, mở lại một thư viện đã lưu, giữ khóa phân vai, sửa bản dịch, đóng mở lại, xuất TXT và MP3 rồi so sánh tệp dữ liệu gốc. Kiểm tra khởi động khi không có sách, có thư mục `Books` và khi cấu hình khởi động không hợp lệ. Các bài đối chiếu dự án cũ vẫn chạy trên dữ liệu tổng hợp.
- **Kiểm chứng** · 357 bài Rust đạt trên toàn workspace. Bốn trường hợp lọc riêng gồm tiến trình phụ trợ, tải model qua mạng, bài CPU dài và vòng đời khóa Windows. Rustfmt, Clippy với -D warnings và Slint Viewer đều đạt. Đã kiểm tra 718 khóa dịch cho 14 ngôn ngữ giao diện và đối chiếu ảnh trước, sau thay đổi. Các API trong kiểm thử dùng máy chủ giả.
- **Gói phát hành nội bộ** · Đã kiểm tra 41 trường hợp đóng gói và 65 trường hợp cập nhật mô phỏng. Biên dịch bộ cài riêng cho 37b. Đối chiếu 725 mục ZIP với manifest, hai EXE với bản release, các tệp hướng dẫn với nguồn và mã SHA-256 của gói. Kiểm tra 5 lần mở portable với 14 tệp mẫu giữ nguyên, trình chọn giọng ở 14 ngôn ngữ. Không cài hoặc gỡ trên máy thật. Xem nhật ký trong `target/studio37/`. Trong lần thử bản trung gian, một cửa sổ đã có handle nhưng tiêu đề vẫn trống. Sau khi chờ tiêu đề xuất hiện, kiểm tra tiếng Thái đạt 5/5 và bản 37b đạt cả 14 ngôn ngữ.

## Studio · m6-internal-36c

**Windows x64 GNU · 0.1.0-alpha.1 · nội bộ, chưa ký.** Bản 36 và 36b là kết quả trung gian. Dùng 36c để kiểm tra. Xem [kế hoạch và đánh giá giao diện](../docs/KE_HOACH_CAP_NHAT_GIAO_DIEN_NATIVE.md) và [phiếu thử](../docs/THU_NGHIEM_NGUOI_DUNG_NATIVE.md).

| Tệp trong `target/packaging/m6-internal-36c/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 50.360.832 | `668e7d75aa83fd3aeb3bedcb8232ab4323c1233ac5db9ecd09375ab1fbeb1185` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 101.765.287 | `963f8dbd223f141dc43475dc7ffbb55d2fe42a854b65f4b9c98f18aab0305f4e` |
| `payload/Noveloud.exe` | 93.931.018 | `9e39dc22e2c8f8b46cbd303f65f0dea0477a80296b415283d07e0689f3b5315b` |
| `payload/reader-mcp.exe` | 3.031.715 | `cb24f2414366db22e70661056dd14e61fef93d95fb051fa61204b8b02088fdd2` |
| `engine.private/wizard.exe` | 21.739.008 | `7105f671fee4d6e943f030bb23498ad66a2be61e73aa5958a22fea9421fc1d17` |
| `engine.private/install.exe` | 27.269.136 | `1b345e01d9370542bb6ddb37712c8c1da17e6445f18386c616cb22169615d1bf` |

- **Thư viện**. Giao diện rộng và hẹp có sáu khu vực. Xem gần đây, tìm tên hoặc tác giả theo Unicode, mở tùy chọn theo sách, lọc và chuyển lưới hoặc danh sách. EPUB nhập mới lấy tác giả đầu tiên và đọc bìa từ thư mục nguồn đã kiểm tra. Rust xác minh bản ghi trên luồng nền. Thống kê dựa trên các chương đã chọn của bản đọc, chỉ cộng thời lượng bản ghi đã xác minh. Dữ liệu thiếu và số chương bằng 0 có cách hiển thị riêng.
- **Quay lại sách**. Cơ sở dữ liệu tiến độ `reading.sqlite3` thuộc workspace, tách khỏi tệp sách. Khóa dựa trên đường dẫn và phiên bản, mỗi phiên bản nhớ một bản đọc và chương gần nhất. Đổi đường dẫn hoặc mở bản sao ở nơi khác có thể không khôi phục vị trí cũ. Lưu tỷ lệ cuộn của danh sách đoạn và vị trí nghe theo mili giây. Mở lại ở trạng thái dừng. Nếu định danh bản ghi thay đổi thì bỏ mốc nghe cũ. Không tự phục hồi vị trí cuộn riêng của chế độ văn bản liền mạch. Kiểm tra sao lưu workspace khi trình đọc đang mở và khôi phục tiến độ trong thư mục mới.
- **Dịch và chi phí**. Xem bốn bước, thông tin gửi ra ngoài, đơn giá có nguồn và ngày, VNĐ khi có tỷ giá có ngày. Trang tham chiếu đã kiểm tra ngày 16/12/2026 gồm [GPT-4o mini](https://developers.openai.com/api/docs/models/gpt-4o-mini), [GPT-4.1 mini](https://developers.openai.com/api/docs/models/gpt-4.1-mini), [GPT-4.1](https://developers.openai.com/api/docs/models/gpt-4.1) và [Gemini 2.5 Flash-Lite](https://ai.google.dev/gemini-api/docs/pricing#gemini-2.5-flash-lite). Giá văn bản tiêu chuẩn dùng để dự toán. Tài khoản, chiết khấu, thuế và phí thực tế do nhà cung cấp quyết định. Không dùng giá của dịch vụ chính thức cho proxy.
- **Biên nhận**. Dự toán có thể trừ kết quả đã hoàn tất của lần chạy đầu, sau khi phân tích hoặc xuất bản thành công. Tệp dự toán chỉ chứa mã băm, chế độ và số token ước tính. Khi kiểm tra, đối chiếu nguồn, phiên bản chạy, cặp ngôn ngữ, endpoint, model, schema, streaming và dấu vết từng phản hồi. Không trừ khi thiếu thông tin, có lần lặp, lỗi, trạng thái chưa rõ hoặc từ xưng hô riêng. Tổng dung lượng phản hồi để đối chiếu trực tiếp giới hạn ở 4 triệu ký tự. Từ ba mẫu phù hợp, thời gian dự kiến dựa trên trung vị tốc độ token đầu ra. Dự toán không quyết định quyền gửi lại. Máy chủ giả kiểm tra hai tập, năm biên nhận, tắt máy chủ rồi xem lại, đổi model và phát lại ngoại tuyến. Không dùng API trả phí.
- **Đọc và nghe**. Ba chế độ, màu giấy, mục lục, trình phát thu nhỏ và toàn màn hình, tốc độ từ 0,5× đến 3×, âm lượng, tự chuyển chương, dừng theo thời gian hoặc cuối chương. Tốc độ thay đổi cả cao độ. Kiểm tra waveform, tua, đoạn hiện tại, dừng cuối đoạn, hẹn giờ bằng đồng hồ mô phỏng và xử lý chương chưa có audio. Dữ liệu lời thoại nháp chỉ dùng để tổng hợp mẫu. Không ghi đè chỉ dẫn đã lưu khi nghe thử.
- **An toàn dữ liệu**. Đã thử lưu trữ giọng trên dữ liệu mẫu, kiểm tra giọng đang dùng và các biến thể. Xác nhận gỡ được thử trên giao diện mô phỏng ở 14 ngôn ngữ, gồm nút Quay lại và chặn bấm đúp. Không gỡ ứng dụng, xóa bộ giọng hay thay đổi thư viện sản xuất. Bài kiểm tra portable dùng `--edit-demo` với Lighthouse để tránh ghi tiến độ vào workspace người dùng. Hai lần kiểm tra thủ công bằng SQLite đã tạo bốn tệp tạm WAL/SHM trên fixture. Đã tách chúng khỏi cây mẫu và chạy lại 7/7 ca chỉ đọc trước lượt toàn bộ cuối.
- **Giao diện**. Catalog 755 khóa, 14 ngôn ngữ. Thử 0, 1, 100 sách, hai cuốn trùng tên, tác giả, tên dài, thiếu và có bìa, trạng thái lỗi, bàn phím, phím tắt và giảm chuyển động. Thử 12 tổ hợp kích thước và tỷ lệ bằng trình kết xuất phần mềm Slint ở 640 × 420, 920 × 720, 1360 × 790 và 100%, 125%, 150%, 200%. Đây là kiểm tra bố cục thư viện và vị trí nút mở sách trong môi trường mô phỏng. Chưa có dữ liệu Narrator, đa màn hình, IME thật hay tỷ lệ hoàn thành của năm người mới.
- **Kết quả**. Lượt cuối trong `release-tests.log` đạt 355 kiểm thử Rust, không có lỗi. Lọc bốn trường hợp gồm tiến trình phụ trợ `process_child_helper`, cài model qua mạng `online_tts_install`, bài CPU dài `long_cpu_offline_synthesis` và vòng đời khóa Windows `isolated_windows_credential_lifecycle`. Đã thử tạo MP3 từ EPUB Việt bằng VieNeu, hành trình sản xuất, OmniVoice CPU và CUDA. Rustfmt, Clippy toàn workspace với `-D warnings`, Slint Viewer, biên dịch release, 67 kiểm tra đóng gói và 65 kiểm tra cập nhật bằng dữ liệu mô phỏng đều đạt.
- **Gói Windows**. ZIP gồm 725 mục. Đã đối chiếu từng tệp với manifest, hai EXE với bản release, mã băm Cargo.lock, tệp SHA-256 và Inno nhúng trong Setup. Trình chọn bộ giọng mở và đóng ở cả 14 ngôn ngữ, kể cả khi có gợi ý tiếng Việt. Năm lần mở portable giữ nguyên 14 tệp mẫu. Xem `target/studio36/` với các tệp `buildc.log`, `packagec.log`, `verified-36c.log`, `launchc.log` và `pickerc.log`.
- **Figma** · Phiên bản `2433374311208154466`. [Mục lục](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=13-125), [36 ảnh kết xuất](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=13-2), [bố cục điều hướng](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=10-2), [khung quyết định](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=12-2). Sáu khung thiết kế có lớp chỉnh sửa được. Nhóm ảnh Slint dùng dữ liệu minh họa, gồm trạng thái mô phỏng, và không thể tương tác trực tiếp.

## Studio · m6-internal-35

Bản thử Windows x64 chưa ký. [Giai đoạn 1 của kế hoạch giao diện](../docs/KE_HOACH_CAP_NHAT_GIAO_DIEN_NATIVE.md) tập trung vào một EPUB đến lần nghe thử và tệp MP3 đầu tiên. [Ảnh Slint trên Figma](https://www.figma.com/design/HLSnyIC42JdOPfxnnIawtk?node-id=9-2) sử dụng dữ liệu minh họa, gồm màn hình lưu tệp và tình trạng thiếu bộ giọng được mô phỏng.

| Tệp trong `target/packaging/m6-internal-35/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 49.417.216 | `500ff9ab38c75d8a471dcf34f7c1207d8f5460b6cfc12c3166bd5a74a8387c8b` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 92.685.585 | `21d6f3c52a51d0da1ee945bbe7585a23b09382eaeecb0e370fe94874df221756` |
| `payload/Noveloud.exe` | 84.853.417 | `eb84587fe950193e40780d0cf38887352dec6595cc17d25ad4a7cd9218ea0013` |
| `payload/reader-mcp.exe` | 3.031.715 | `cb24f2414366db22e70661056dd14e61fef93d95fb051fa61204b8b02088fdd2` |
| `engine.private/wizard.exe` | 21.743.616 | `0258b5cb7b1d66c41f91dd149488a02a172e75422139bdae67227ec4a3db10b8` |
| `engine.private/install.exe` | 26.325.642 | `72b50ea47ca2f04ab411935da0c5f25805a286b2e075419e234f51adcacef515` |

- Chọn **Mở sách của tôi** từ trang đầu hoặc **Chọn tệp** trong **Nhập sách**. Với một EPUB, đọc tên, số chương và ngôn ngữ trên luồng nền. Khi chọn dịch, chuyển qua bước xem lại tại máy, bỏ xác nhận cũ. Tạo nhanh dùng danh sách bộ đọc và giọng riêng, giữ nguyên phân vai biên tập.
- Đề xuất bộ giọng dựa trên ngôn ngữ gốc, bộ đã cài và số luồng CPU khả dụng. Khi có tối đa hai luồng, ưu tiên eSpeak nếu hỗ trợ ngôn ngữ. Với tiếng Việt ưu tiên VieNeu. Khi không có bộ đọc phù hợp, trình cài tương tác gợi ý một lựa chọn, không tự cài. Chưa đo tốc độ và chất lượng để xếp hạng giọng.
- Lượt cuối đạt 331 bài Rust. Bốn bài được lọc gồm tiến trình trợ giúp, credential Windows, cài model trực tuyến và đọc CPU dài. Rustfmt, Clippy toàn workspace với `-D warnings` và Slint Viewer cho Studio, Setup, quản lý giọng đều đạt. Viewer có thông báo chưa đặt edition.
- EPUB tiếng Việt tổng hợp hai chương, 26 giọng VieNeu trên CPU. Nghe thử chạy với âm lượng bằng 0, không sinh MP3. Lượt xuất tạo MP3 4,05 giây đã kiểm tra bằng FFmpeg và FFprobe. Lần xuất trùng tên giữ nguyên từng byte của EPUB và MP3. Không sinh Books, recordings hoặc nhật ký ai-trial trong thư mục thử.
- Kiểm tra chuột và bàn phím với lựa chọn tác vụ, đổi ngôn ngữ gốc, chọn giọng, giữ bản phân vai đang soạn, trường hợp thiếu bộ giọng, cửa sổ hẹp và yêu cầu chuyển đến bước xem lại. Kiểm tra 14 ngôn ngữ trang đầu và trợ giúp model. Không gọi AI trả phí.
- Đã xác minh 725 mục ZIP, hai EXE so với bản release, Inno nhúng và mã băm. Đạt 67 kiểm tra đóng gói, 65 kiểm tra cập nhật portable trên dữ liệu giả và 5/5 lần mở Studio. 14 tệp thử không đổi. Cửa sổ quản lý giọng mở và đóng được ở 14 ngôn ngữ, kể cả khi truyền tiếng Việt làm ngôn ngữ gốc.
- Nhật ký và ảnh tại `target/first35/`. Còn thử trực tiếp với người mới, cài và hủy tải trên máy sạch, đánh giá âm thanh bằng tai, hộp thoại tệp và trình phát mặc định của Windows.

## Studio · m6-internal-34

Bản thử Windows x64 chưa ký. Trong **Phân tích và dịch**, chọn EPUB để xem token đầu vào, đầu ra và tổng ước tính trước khi xác nhận phí. Bước ước tính không tạo biên nhận hay đọc khóa API.

| Tệp trong `target/packaging/m6-internal-34/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 49.301.504 | `ece6420c79d778f4c4ed359d261b0ff961cb9ddddbcff1929ea864d1bd5e8763` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 91.368.985 | `7b4a002efa231e290185f28a4b0a495ee4ad649754648293da3bb8f72f8bdb33` |
| `payload/Noveloud.exe` | 83.537.395 | `d92b9448f0132c0095d6e36417470303384c980c36744f1f6bb1a973618290e4` |
| `payload/reader-mcp.exe` | 3.031.715 | `cb24f2414366db22e70661056dd14e61fef93d95fb051fa61204b8b02088fdd2` |
| `engine.private/wizard.exe` | 21.744.640 | `411b23eec43ed6d00081432779f34ae78df6aa660caaf3131ee005c86215ddc2` |
| `engine.private/install.exe` | 26.222.609 | `55c89d3594a68c27d333683e897f92f48ad9e247d092054e12ab534c1a5e9b17` |

- EPUB tổng hợp hai chương, 8.498 ký tự, từ tiếng Anh sang tiếng Việt cho dự tính 31.510 token đầu vào và 23.050 đầu ra. Tổng khoảng 54.560, còn 26.640 nếu chỉ dịch lại. Chưa đối chiếu với hóa đơn thật. Số liệu cho cả sách theo các bước được chọn, chưa trừ biên nhận có thể dùng lại. Chi phí phát sinh do đối chiếu vai, sửa lỗi, suy luận, gửi lại và ảnh hưởng của từng bộ tách token chưa thể xác định trước.
- Đã thử chế độ chỉ phân tích, cùng ngôn ngữ, thay tệp, xóa nguồn, nhiều chương và nhóm dịch, kiểm tra hủy xác nhận, không tạo thư viện hay nhật ký AI. Đã xem ảnh Slint tiếng Việt và Anh, gồm cửa sổ 640 × 760.
- 327 bài Rust đạt, lọc bốn bài như bản 33. Rustfmt, Clippy toàn workspace với `-D warnings` và Slint Viewer đạt. Đã đối chiếu 725 mục ZIP, hai EXE với bản release, SHA-256 và Inno nhúng. Hai lượt thử portable cuối đạt 10/10 lần mở, giữ nguyên 14 tệp mẫu.
- Lượt thử portable ban đầu gửi Close ngay khi cửa sổ model đang kiểm tra SHA-256 và chờ thoát quá hạn. Khi đang bận, lần đóng đầu dừng kiểm tra, cửa sổ vẫn mở. Đã cập nhật bài thử để đóng tiếp khi dừng và xác minh thoát thành công ở 14 ngôn ngữ, mặc định và `--en`. Không đổi xử lý đóng của sản phẩm.
- Nhật ký thử tại `target/estimate34/`. Không gửi yêu cầu AI trả phí, không chạy cài đặt trên Windows sạch.

## Studio · m6-internal-33

Bản thử Windows x64 chưa ký. Studio dùng chung danh sách 14 ngôn ngữ với bộ cài. Lựa chọn được lưu trong `preferences.json` khi lưu tùy chọn. Nếu chưa có lựa chọn, Studio lấy `SetupLanguage` của tài khoản Windows, mặc định tiếng Việt khi không có giá trị hợp lệ. Tùy chọn tiếng Anh và tiếng Việt của bản cũ vẫn được nhận diện.

| Tệp trong `target/packaging/m6-internal-33/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 49.288.192 | `88d3b788cc4210502dffcd0ff6d2ddd27e203f532fec1663bb0cb8931b5538e7` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 91.217.283 | `d4efac75fedab59bfd4a595c1d9cb22f2305faf59826451dc7b91ecb73965820` |
| `payload/Noveloud.exe` | 83.385.713 | `786666907eeaa7a4403d8b89330bf31494a3d6a253a9da1ef7fa90800446fe5b` |
| `payload/reader-mcp.exe` | 3.031.715 | `cb24f2414366db22e70661056dd14e61fef93d95fb051fa61204b8b02088fdd2` |
| `engine.private/wizard.exe` | 21.744.640 | `d5174c5b674c93b3af5d04079a0db76f4f5acadfd767f013f35f864ed53d1caf` |
| `engine.private/install.exe` | 26.209.389 | `558beed01f665be8e525313267cf83b4492fc574433e81888d2b8560d5365d79` |

- Bộ cài và cửa sổ quản lý TTS chỉ hiện trợ giúp model khi rê chuột lên ⓘ. Bấm tên model vẫn đổi lựa chọn. Đã tái hiện lỗi trên tên OmniVoice trước khi sửa. Kiểm thử Slint kiểm tra năm model bằng 14 ngôn ngữ, rê chuột và ghim nội dung, cùng phím Enter, Space và Esc. Cửa sổ model độc lập được kiểm tra cả ở 490 × 420.
- Đã dùng chuột và bàn phím mô phỏng để chuyển qua 14 ngôn ngữ, ghi và đọc lại tùy chọn, kiểm tra chỉ số ngôn ngữ nguồn và bản đọc không đổi. Đã xem ảnh trang hướng dẫn, Cài đặt và trợ giúp model. Danh mục Studio có 561 mục cho mỗi ngôn ngữ bổ sung. Chưa có người bản ngữ duyệt toàn bộ bản dịch. Một số thông tin lịch sử AI, chẩn đoán kỹ thuật và lỗi thư viện vẫn có thể hiện bằng tiếng Anh. Bản ghi mẫu có tiếng Anh và tiếng Việt.
- Đã kiểm tra 725 mục ZIP, hai tệp EXE so với bản release, mã băm và bộ cài Inno nhúng trong Setup. Hai lượt thử ZIP đạt 10/10 lần mở, gồm năm lần với PATH không có Cargo, Node hay Python. 14 tệp mẫu không đổi. Đã mở cửa sổ model với từng mã ngôn ngữ, kiểm tra tiêu đề thực tế, chế độ mặc định và tham số cũ `--en`. Không cài model qua mạng hoặc cài lại ứng dụng trên máy người dùng.
- Lượt cuối đạt 325 bài Rust, không lỗi, lọc bốn bài gồm tiến trình trợ giúp, credential Windows, cài model trực tuyến và đọc CPU dài. Sau khi đổi cách viết câu xác nhận MCP, bài thử kiểm tra đầy đủ nội dung xử lý cục bộ, không gọi AI hoặc API trả phí và phê duyệt một lần. Rustfmt và Clippy toàn workspace với `-D warnings` đạt. Slint Viewer kiểm tra ba giao diện thành công, có thông báo chưa đặt edition.
- Nhật ký và ảnh thử cục bộ nằm trong `target/locale-work/`. Chưa kiểm tra cài mới trên Windows sạch hoặc thay đổi thiết lập người dùng đã có.

## Studio · m6-internal-32

**Bản thử Windows x64 đã tách WebApp** · Build release GNU ngoại tuyến từ cây mã Native xuất riêng bên ngoài kho làm việc. Máy build dùng cache Cargo, GCC, FFmpeg và Inno Setup có sẵn. Tệp dưới đây chưa ký. Không dùng để cập nhật tự động.

| Tệp trong `target/packaging/m6-internal-32/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 49.065.472 | `f0707b9c99f7f373cb39821aee27c6604fe96210b90e94736d1ed9fbf0c1b396` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 88.746.452 | `03bad28e8e2355d9c8d7977b553488a8b236c7d23ea77a57366f7afaee379fa5` |
| `payload/Noveloud.exe` | 80.915.116 | `386caae4e75c425090e4910c6dbf09b11d9a427597c819113231f76ec69f4541` |
| `payload/reader-mcp.exe` | 3.031.885 | `12e3caee156b696d4d931bf66e6be4acc666811d0ebdae4c4a7400f84c3c6353` |
| `engine.private/wizard.exe` | 21.744.640 | `865170d651659092909959a15beb5a67cf861d8c146364e324ca702d06ca3d78` |
| `engine.private/install.exe` | 25.994.319 | `e7ef5f7d78f9619c93ee219d7492b881d089c40b947fc1750adf383f88d7bfdf` |

### Kiểm thử bản 32

- Mã ứng dụng ở commit `447d46e`. Cây tách riêng đạt **315 bài Rust**, lọc 10 bài. Cây có model cục bộ đạt **321 bài Rust**, lọc bốn bài. Không có bài lỗi hoặc bỏ qua trong các nhóm đã chọn. Hai lượt bao phủ nhiều bài trùng nhau. Xem `target/ed30/isolated32.log` và `all32.log`.
- Cả hai lượt lọc tiến trình trợ giúp, vòng đời credential Windows, tải model qua mạng và bài CPU dài. Cây tách riêng lọc thêm sáu bài cần pykakasi hoặc môi trường TTS cục bộ. Sáu bài đó đạt trong cây phát triển, gồm CPU, CUDA và hành trình sản xuất với máy chủ giả. Thử riêng VieNeu CPU trong môi trường không có gói `story_audiobook` tạo WAV mono 48.000 Hz, 103.680 mẫu. Không gửi yêu cầu AI trả phí.
- Rustfmt, Clippy với `-D warnings`, Ruff và Slint Viewer đạt. Viewer báo chưa đặt edition. Đã xem ảnh VI/EN, đổi tùy chọn và kiểm tra việc xóa xác nhận khi đổi cấu hình. Ảnh hai trạng thái bản nháp và cửa sổ chép chỉ dẫn 640 × 420 khớp từng byte giữa hai cây. Đạt 67 kiểm tra đóng gói và 65 kiểm tra cập nhật portable bằng dữ liệu thử.

### Chạy lại và phục hồi

- Bản 31 bổ sung chuyển cảm xúc được chọn thủ công và khoảng nghỉ khi tạo lần phân tích mới. Cảm xúc tự động không được gắn dấu sửa tay. Kiểm tra biên theo ký tự Unicode, loại đoạn, đổi ID đoạn, mốc cuối lời dịch mới và nội dung tại mốc bên trong đoạn. Thử thay câu bằng câu khác có cùng số ký tự và chèn mốc trùng đều làm giao dịch thất bại, không để lại cảm xúc đã chép. Tạo phiên bản trắng loại dấu cảm xúc của phiên bản trước. Bản 31 đạt 313 bài Rust trong cây tách riêng, lọc 10 trường hợp. ZIP trung gian có SHA-256 `d077212eb763545a399b0df74b0af7324b399217e272d57a66ffb767b9652f68`.
- Bản 32 kiểm tra lại một bản nháp dịch Python đang chờ ngay sau nhóm đã có biên nhận. Trên chương mẫu 135 đoạn, đã thử lần lượt bản nháp ở nhóm 2, 3 và 4. Khôi phục được một dấu phẩy thừa trong chuỗi JSON. Kiểm tra nhóm kế tiếp dùng đúng mã băm theo phần trước, một lần duyệt gửi một nhóm tới máy chủ giả, mở lại dùng biên nhận. Từ chối mười tình huống bất nhất trong dữ liệu và lịch sử gửi. Khi nhóm cuối hợp lệ, đã đóng máy chủ giả trước khi xuất TXT và điền 132 đoạn vào bản sao Native, giữ ba câu sửa tay và nguyên trạng cơ sở dữ liệu Python gốc. Chưa hỗ trợ bản nháp phân tích Python, sửa nháp bằng AI hoặc tiếp tục tự động từ trạng thái chưa rõ kết quả.
- Bộ tham chiếu từ [Use-TestReference.ps1](tools/Use-TestReference.ps1) khớp cả 56 tệp đã xuất độc lập. Ba kiểm thử worker, hai kiểm thử sinh dữ liệu và 30 tài nguyên kịch bản đạt. Đã phục hồi bản lưu WebApp từ bundle vào kho trống và chạy 28 tệp kiểm thử Python trên bản phục hồi với môi trường phụ thuộc đã có. Kết quả là 619 đạt và hai bài liên kết tượng trưng bị bỏ qua vì thiếu quyền trên Windows. Không thay đổi quyền hệ thống.

### Đóng gói và khởi động

- Đối chiếu 725 mục trong ZIP, hai tệp thực thi với bản build tách biệt, mã băm và nội dung Inno nhúng đúng một lần trong Setup. Dữ liệu dùng để tính dấu kích hoạt của cả năm bộ đọc giống bản 29b. Các tệp worker và khóa gói khớp từng byte trong hai bản Studio. Đã tổng hợp bằng eSpeak NG với Python cô lập, không cài WebApp. Chưa chạy nâng cấp tại chỗ với môi trường người dùng.
- Lần mở đầu của từng nhóm mất 87,56 ms và 186,93 ms tới lúc có handle cửa sổ. Bốn lần tiếp theo ở mỗi nhóm mất 24,29–36,09 ms và 83,38–123,85 ms. Nhóm thứ hai chạy trong thư mục riêng, không có Cargo, Node hay Python trong PATH. Cả 10 lần đo dùng 34,17–35,80 MiB, không thấy tiến trình con hoặc cổng TCP lắng nghe lúc lấy mẫu. 14 tệp mẫu không đổi. Đã kiểm tra bốn cấu hình quyền MCP, khóa bảo trì và cửa sổ model VI/EN.
- Chưa kiểm tra vòng đời Setup trên Windows sạch, IME, trình đọc màn hình, iGPU hay toàn bộ thư viện thật. Vẫn có 49/414 mục cần rà soát giấy phép. Xem [bảng đối chiếu và cách quay lại WebApp](WEBAPP-CUTOVER.md).

## Studio · m6-internal-30

**Tách mã nguồn** · Từ commit `41560ec`, Git theo dõi 343 tệp dưới `native/`. Đã xuất riêng thư mục này sang thư mục tạm bên ngoài dự án và dùng Cargo với `--release --locked --offline --workspace --bins --examples`. Bản đóng gói dưới đây lấy từ lần build tách biệt. Máy thử có sẵn Rust GNU, bộ nhớ đệm Cargo, GCC, FFmpeg và Inno Setup. Chưa thử cài đặt trên Windows sạch.

| Tệp trong `target/packaging/m6-internal-30/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 49055232 | `252e6e55615d604369747e186bff33e29dfc36a5b471feb54ba043a03b815f69` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 88621919 | `ac6fd787f2a8ec140103f93acd239e947a041549aec20c8ca22f3bb1accc5728` |
| `payload/Noveloud.exe` | 80790840 | `edc7d29a1094a9cad202c242a53a3bdc01c1fc489c0a017553ca68cb9902bff0` |
| `payload/reader-mcp.exe` | 3031885 | `12e3caee156b696d4d931bf66e6be4acc666811d0ebdae4c4a7400f84c3c6353` |
| `engine.private/wizard.exe` | 21744640 | `b0ce853a1db50dd00f54dc5097f2a28e5284acbfb5b397f327fc13512e0767ae` |
| `engine.private/install.exe` | 25983830 | `32f887408bfb5474389db6bd51fd64bfd0539725269e3a1b276ff856e1fcd39d` |

- Thư mục build không có `src/`, `frontend/`, `docs/` hay `.venv/`. Các bộ công cụ được cấp qua đường dẫn bên ngoài. Cả 725 mục của ZIP đã được đối chiếu với manifest và payload. Hai EXE khớp bản build tách biệt. Đã đối chiếu từng byte của Inno trong Setup. Dùng `-ExpectedZipSha256` với mã trên khi chạy `Test-PortableLaunch.ps1` từ một cây build khác. Chưa ký số.
- [Worker](worker/) và ba mô-đun trợ giúp trong EXE khớp từng byte bản đã dùng ở 29b. [Kiểm thử độc lập](worker/test_standalone.py) dùng Python với `-I -S -B`, thư mục tạm và không có gói WebApp. Đã chạy eSpeak NG từ model cục bộ, tạo WAV mono 22.050 Hz, 41.883 mẫu với đỉnh PCM 20.826. Mẫu audio đối chiếu `test-support/the-letter.mp3` không được nhúng trong EXE.
- [Bộ tham chiếu Python](README.md#kiểm-thử-khi-đã-tách-webapp) gồm 56 tệp Python từ nhánh lưu trữ, loại phần giao diện web, máy chủ MCP và launcher. Lượt riêng với môi trường Python 3.12 tạo bằng `venv --without-pip` đạt 119 bài Rust ở các crate AI, nhập sách, phiên bản, lưu trữ và pipeline. 30 tài nguyên kịch bản khớp khi dùng thêm pytest. Nhật ký kiểm tra cục bộ nằm dưới `target/ed30/`.

### Kiểm tra độc lập và hồi quy

- Cây Native riêng đạt 294 bài Rust, 27 bài có điều kiện được bỏ qua theo mặc định. Ba bài worker Python đạt với thư viện chuẩn. Trong cây phát triển, lượt có model cục bộ và Python tham chiếu tách rời đạt 317 bài Rust, lọc bốn trường hợp gồm tiến trình trợ giúp, cài trực tuyến, đọc CPU dài và tạo credential thử nghiệm. Hai lượt có nhiều bài trùng nhau. Rustfmt, Clippy toàn workspace, Ruff và Slint Viewer đạt. Viewer báo chưa đặt edition.
- 67 kiểm tra đóng gói và 65 kiểm tra cập nhật portable đạt. Hai lượt chạy lại sau khi sửa phép đo đạt 10/10 lần mở, 25,45–77,06 ms tới lúc có cửa sổ, 36,06–36,29 MiB khi lấy mẫu. Không phát hiện tiến trình con hoặc cổng TCP lắng nghe ở các lần lấy mẫu. 14 tệp mẫu không đổi. Đã mở và đóng cửa sổ chọn model tiếng Việt và tiếng Anh. Đây là thời gian tới lúc có handle cửa sổ, chưa đo lúc thư viện sẵn sàng thao tác.
- Lượt đầu ở cây tách biệt đạt 5/5. Một lượt khác cảnh báo tiến trình con ở cửa sổ model. Bộ kiểm tra cũ chỉ dựa vào PID cha. Đã tái hiện cảnh báo bằng bản ghi cũ hơn tiến trình cha và kiểm tra bộ lọc mới vẫn từ chối tiến trình con mới. Log cũ thiếu tên và thời điểm tạo nên chưa xác định được nguyên nhân riêng của lượt đó. Giữ lại kết quả ở `launch.log`, `stale-red.log`, `stale-green.log`, `real-red.log`, `launch2.log` và `launch3.log`.
- Xem [đối chiếu từng luồng và cách phục hồi WebApp](WEBAPP-CUTOVER.md). Đã nhập bundle vào một kho Git trống và kiểm tra `git fsck --full`, mã cây thư mục WebApp trùng bản lưu. Chưa chuyển dữ liệu sản xuất.

## Studio · m6-internal-29b

| Tệp trong `target/packaging/m6-internal-29b/` | Byte | SHA-256 |
|---|---:|---|
| `engine.private/install.exe` | 25994028 | `944f2989bb5367aed746901cb924aeddb211dec578201e7c2f730703b76babe1` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 88659987 | `e3bfcf6655baea008de966940dd12d4905dafdff1d3416035bcb2000022f1df4` |
| `payload/Noveloud.exe` | 80829287 | `00e8c8d9156f94eb110de23f8b8a8f84527dff47087f218d8c0c3b00db10f7ae` |
| `payload/reader-mcp.exe` | 3031715 | `cb24f2414366db22e70661056dd14e61fef93d95fb051fa61204b8b02088fdd2` |
| `engine.private/wizard.exe` | 21742592 | `8da6737f1ef56e352d4c85f278fff5bdc96955eb8d67256871591dbc8d2f9716` |
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 49063936 | `cfbb5b333541ed85af17357c6c2bd9a05ce4cbe440d6c2fa20bc33cc3a41ccc3` |

Đã xác minh 725 mục trong ZIP với manifest và nội dung thư mục đóng gói, so khớp hai tệp thực thi với bản release và so từng byte của Inno bên trong Setup. Bản thử chưa ký. Mã băm dùng để đối chiếu tệp đã nhận. Nhật ký và ảnh thử nằm trong `target/ed29/`.

- `final.log` ghi 315 bài Rust đạt, 0 lỗi, 0 bỏ qua. Lọc riêng `process_child_helper`, `online_tts_install` và `long_cpu_offline_synthesis`. Không tải lại model hoặc chạy lại hai bài dài Kokoro và Supertonic ở lượt 29b. Đã thử VieNeu CPU/CUDA, OmniVoice CPU/CUDA, MP3, M4B, OCR, MCP, lịch sử dịch tiếp và khôi phục SQLite. Hai ca gửi chậm và dịch song song cùng đạt 10 lượt riêng trong `sockets.log`. Rustfmt, Slint Viewer và Clippy toàn workspace với `-D warnings` đều đạt. Slint Viewer có thông báo chưa chọn edition.
- [Thử qua Studio](crates/app/src/tests/migration_ui.rs) chạy trên backend kiểm thử Slint. Xác nhận phiên bản đầu đã ẩn không xuất hiện lại, mở đúng bản 2, xem lại giọng khóa, thay câu tiếng Việt, mở lại thư viện đã chọn rồi xuất TXT và kiểm tra MP3 bằng FFmpeg. Xem `migrate-vi.png` và `migrate-en.png`. Các ảnh dùng thư mục tạm. Lượt bổ sung `longtts.log` với `READER_MIGRATION_LONG_TTS=1` đạt sau 227,94 giây cho toàn bộ hành trình gồm chuyển thư viện, sửa chương 67 đoạn, mở lại, tạo MP3 VieNeu và xác minh audio. Đây là thời gian của bài thử, không phải thời lượng MP3.
- `launchb.log` ghi 5 lần mở ZIP đối chiếu với bản release, 47,02–112,77 ms, 35,68–35,71 MiB. `isolated.log` ghi 5 lần mở từ thư mục tách nguồn và không có Cargo trong PATH, 57,84–109,85 ms, 34,24–34,40 MiB. Cả hai lượt giữ 14 tệp mẫu, không thấy tiến trình con hay cổng TCP lắng nghe khi lấy mẫu. Đã kiểm tra bốn tổ hợp quyền MCP, khóa bảo trì và trình chọn model hai ngôn ngữ. Đây vẫn là cùng máy phát triển.
- Các công cụ đóng gói dùng chung đã đạt 66 kiểm tra với `-CompileInstaller` và 65 kiểm tra cập nhật portable trên dữ liệu thử. Chưa thử vòng đời cài đặt thật trên máy sạch. Còn 49 trong 414 mục giấy phép cần rà soát.

[Chương lớn](crates/app/tests/migration_large.rs) có 330.000 ký tự, 10.000 đoạn và 100 câu sửa tay. Bài thử phát hiện thay đổi tên tệp dù kích thước không đổi, hủy ngay trước khi công bố rồi thử lại. Đã đối chiếu từng ID, nguyên tác Unicode, bản dịch và cờ sửa tay. Bản gốc giữ nguyên từng byte. Bản làm việc giữ lịch sử chưa rõ kết quả và không kế thừa quyền gửi API.

Thời gian của toàn bài thử giảm từ 85,87 giây ở bản 29 xuống 2,26 và 2,07 giây trong hai lượt ở bản 29b trên cùng máy phát triển. SQLite chỉ đếm độ dài văn bản một lần mỗi chương. Khi điền phần dịch còn thiếu, Rust lập chỉ mục ký tự một lần rồi đối chiếu phạm vi từng câu. Các phép đo có tác vụ khác đang chạy, không dùng làm cam kết tốc độ trên máy khác.

## Studio · m6-internal-29

Bản trung gian có SHA-256 ZIP `a3289d4ec16a31240da2bc890fa3cb44ac7ede24d0fc742109e7f0a8f0f54740` và Setup `0ceb773a0f12d6e4a49e8751a4749170ec1a7cfac81b2f3fd94d458758f42f80`. Hai lượt mở ZIP đạt 10/10, 14 tệp mẫu giữ nguyên. Hai ca kiểm thử gặp lỗi trong lượt toàn bộ đầu tiên gồm máy chủ giả nhận kết nối thứ hai và giới hạn 240 giây cho chương tiếng Việt 67 đoạn. Bản 29b tách kiểm tra dài và thử riêng trường hợp phần thân HTTP đến sau header.

**Phạm vi** · [Chuyển thư viện](README.md#chuyển-thư-viện-webapp-sang-bản-làm-việc-native) tạo bản làm việc dưới `Migrations`. Một thư mục nguồn chỉ có một bản sao được công bố trong cùng kho dữ liệu. Thư viện gốc, thư mục sách Native đã có và bản dự phòng được giữ riêng. Cần thử trên dữ liệu được phép trước khi thay WebApp.

- [Khôi phục](crates/app/tests/migration.rs) tạo thư viện Python v8, v11 và v12 có bản đang dùng khác bản chính. Từ chối tác vụ đang chạy, chấp nhận lịch sử đã hoàn tất, kiểm tra rollback, đổi phiên bản khi có lệnh ghi cũ, xác minh bản dịch Unicode, chương và tệp gốc. Thử tạo phiên bản mới rồi quay lại bản 2. Sau khi khôi phục toàn bộ kho Native với tùy chọn nâng cấp, bản dự phòng lồng bên trong vẫn khớp manifest ban đầu.
- [Dịch tiếp](crates/app/src/trial_tests/series.rs) dùng máy chủ giả cho ba nhóm còn thiếu. Sau khi tắt máy chủ, thao tác điền chương vào bản sao Native lưu 132 đoạn, giữ ba câu sửa tay, chặn xác nhận cũ và từ chối ghi lên bản Python. Nhật ký tiếp tục gắn với đường dẫn và nội dung cơ sở dữ liệu. Hoàn tất chương đang dịch trước khi sửa chương khác hoặc chuyển thư mục.
- [Sửa kịch bản](crates/ai/tests/repair.rs) dùng lại bản nháp khi mở lại nhật ký. Chỉ nhận đúng thứ tự câu và lựa chọn trái hoặc phải. Từ chối lựa chọn không rõ, trường bổ sung, đoạn được bảo vệ và câu quá 1.200 ký tự. Cần xác nhận riêng từng lần sửa. [Ngôi kể](crates/storage/tests/transfer.rs) kiểm tra dấu sửa toàn chương, từ chối tên nhân vật thay đổi và đánh dấu bản dịch máy cần duyệt lại.
- [Đối chiếu Python](../docs/KE_HOACH_CHUYEN_DOI_NATIVE.md) trên 24 tệp đạt 557 bài. Hai bài tạo liên kết tượng trưng trong `test_project_runs.py` và `test_series_store.py` bị bỏ qua vì Windows thiếu quyền. Cả 30 tài nguyên script khớp. Hai tệp bổ sung `test_segment_boundaries.py` và `test_multilingual_execution_core.py` đạt 50 bài. Không gửi yêu cầu tới nhà cung cấp AI thực.

## Studio · m6-internal-28b

Bản Windows x64 nội bộ chưa ký. Dùng bản này khi kiểm thử dữ liệu mẫu. Giữ nguyên WebApp và thư viện đang dùng.

| Tệp trong `target/packaging/m6-internal-28b/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 87211469 | `8f47ae9a7a7ee34c4c14115e4c8a9af69a56ca1defd789a5169b85fc77ba9c80` |
| `payload/Noveloud.exe` | 79381765 | `fcfa0a8a93fcd62f3a12a70e48ec24d9347210c3136d4338ceb150dbe4d79aef` |
| `payload/reader-mcp.exe` | 3031715 | `cb24f2414366db22e70661056dd14e61fef93d95fb051fa61204b8b02088fdd2` |
| `engine.private/wizard.exe` | 21742592 | `fe5f7d4e68a0cb3d06bc96a4d0e179eaf7cec85851f8bba2f35547fbf9a03266` |
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 48882176 | `0dcc6a0a378f8681d20ef0bf17bcf58012afed29d87fda058e33f232b7c4f448` |

- So với [bản 28](#studio--m6-internal-28), Studio kiểm tra độ dài từ xưng và từ gọi trước khi tạo lần chạy. Ca thử 81 ký tự không mở nhật ký AI và không gửi yêu cầu. Tùy chọn được tắt mặc định. Khi giữ tùy chọn này tắt, việc chép quy tắc diễn ra sau bước dịch, chỉ trên máy.
- [Bài thử tiếng Việt](crates/app/src/tests/direction.rs) lưu một khoảng nghỉ mới sau câu có emoji. Vị trí trong SQLite khớp vị trí chia lời đọc. Kế hoạch tổng hợp có hai cụm với khoảng nghỉ 740 ms. Ảnh Slint trong `target/ed28/` gồm `direction-vi.png` ở 640 × 420, `scene-range-en.png` cho phạm vi ba đoạn, hai trang chào và hai trang cấu hình API.
- ZIP có 725 mục. Đã đối chiếu từng tệp với manifest, mã băm độc lập của ZIP, hai EXE release và đối chiếu toàn bộ byte của Inno bên trong Setup. Cả bốn tổ hợp quyền đọc văn bản và điều khiển MCP cho đúng danh sách lệnh. `hash-launchb.log` ghi năm lần mở từ ZIP trong lúc có tác vụ biên dịch. Cửa sổ xuất hiện sau 120,44–466,49 ms. RAM tại thời điểm lấy mẫu là 35,49–35,64 MiB. Không thấy tiến trình con hay cổng TCP lắng nghe. Cả 14 tệp mẫu giữ nguyên. Đã thử khóa bảo trì và mở trình chọn model tiếng Việt và Anh.
- Lượt cuối trong `target/ed28/final.log` đạt 307 kiểm thử Rust, 0 lỗi, 0 bỏ qua, ba bộ lọc như bản 28. Dùng `--test-threads=3`. Lượt trước đó ở `allb.log` dừng một worker giả ngay lúc khởi động Python vì ngưỡng 1,2 giây. Đã sửa riêng bài thử để đợi tối đa 6 giây, ghi dấu khi vào bước tổng hợp giả kéo dài 30 giây và kiểm tra worker đã bị dừng. Lượt riêng và lượt toàn workspace đều đạt. Không đổi timeout của ứng dụng. Rustfmt, Clippy toàn workspace với `-D warnings` và Slint Viewer đạt. Hai phép thử CPU dài và 557 kiểm thử Python dùng chung kết quả với bản 28.
- `pkgtestb.log` ghi 66 kiểm tra đóng gói đạt. `updatesb.log` ghi 65 kiểm tra cập nhật portable đạt với chữ ký giả lập. `launchb.log` ghi thêm năm lần mở đối chiếu với EXE release, 75,82–197,68 ms, 35,50–35,70 MiB. Tổng cộng hai lượt gồm mười lần mở, 14 tệp mẫu giữ nguyên ở cả hai lượt. Kiểm tra cũ đối chiếu ZIP 28 với EXE 28b bị từ chối đúng thiết kế. Khi đối chiếu bằng mã băm đã xác minh của chính bản 28, năm lần mở đều đạt trong `launch28-pinned.log`.
- [Danh mục giấy phép](packaging/LICENSE-REVIEW.md) bổ sung 16 văn bản nguồn riêng biệt, tổng cộng 26 bản sao cho 20 gói Rust. Kiểm tra revision và SHA-256 khi đóng gói. Vẫn còn 49 trong 414 gói cần xem xét. Không kèm model hay FFmpeg. Chưa thử trên Windows sạch, chưa ký, chưa phát hành.

## Studio · m6-internal-28

Bản kiểm tra trung gian cho Windows x64. Không dùng để nâng cấp thư viện sản xuất. Sau khi đóng gói đã phát hiện trường hợp từ xưng hô trên 80 ký tự chỉ bị chặn khi chuẩn bị gửi nhóm dịch. Không bật gửi từ xưng hô với bản này. Bản 28b chuyển kiểm tra lên trước khi tạo lần chạy.

- [Kiểm tra chương và tập](crates/app/src/trial_tests/series.rs) dùng hai tệp có số 2 và 10 trong tên. Hai yêu cầu dịch phải cùng đến máy chủ giả trước khi nhận phản hồi. Chạy lại tuần tự dùng lại đủ năm biên nhận. Giữ giọng khóa cho sách chỉ có lời kể, ngôi kể đã sửa theo đoạn, bản dịch sửa tay và từng byte của cơ sở dữ liệu gốc. Khi đổi nội dung tập thứ hai, Studio từ chối nguồn. Kiểm tra xung đột tệp giọng xác nhận không xóa tệp có sẵn.
- [Kiểm tra tiếp tục](crates/pipeline/tests/python_continue.rs) dùng bản sao v11/v12, 135 đoạn và ba nhóm còn thiếu. Mỗi lần phê duyệt gửi tối đa một nhóm. Từ chối phê duyệt đã dùng, lỗi biên nhận, sai nhà cung cấp, khóa đang bận và nhật ký bị thay thế. [Kiểm tra sửa bằng chứng](crates/ai/tests/evidence_repair_edges.rs) từ chối lấy câu của dòng khác, thay danh tính, thay nhận định và nối hai trích đoạn không liền nhau. Kiểm tra bằng máy chủ giả, không gửi API tính phí.
- [Sửa cảnh và khoảng nghỉ](crates/storage/tests/editing.rs) kiểm tra cảnh lồng nhau, hủy duyệt, sửa đổi chồng chéo và lỗi ghi bằng trigger. Python mở lại được cơ sở dữ liệu đã sửa. [Kiểm tra hết dung lượng](crates/storage/src/editing/full_disk.rs) hạ giới hạn trang của SQLite trên bản sao rồi kiểm tra lần ghi lại. Đây là mô phỏng ở SQLite.
- [Kiểm tra MCP](crates/app/src/mcp_tests.rs) kiểm tra lệnh đã xếp hàng sau khi tắt cầu nối, sai mã tác vụ, đổi phiên bản, đổi cấu hình API hoặc đích xuất sau khi hiện yêu cầu. Kiểm tra riêng điều kiện chọn quyền, xác nhận và named pipe trong `reader-bridge`. Không thử điều khiển từ tài khoản Windows khác.
- `target/ed28/all.log` ghi 304 kiểm thử Rust đạt, ba bộ lọc dành cho tiến trình phụ và hai bài TTS dài hoặc cần tải model. Có chạy VieNeu CUDA, OmniVoice CPU/CUDA, eSpeak, FFmpeg, M4B, OCR, ứng dụng Slint, khôi phục và migration. Hai bài TTS đã chạy riêng theo bảng dưới. Rustfmt, Slint Viewer và Clippy với `-D warnings` đạt. `pytest.log` và `reference.log` ghi 557 kiểm thử tham chiếu Python đạt trên 24 tệp trong kế hoạch. Hai bài bị bỏ qua do thiếu quyền tạo symlink trên Windows. Cả 30 tài nguyên kịch bản đều khớp.

### Tổng hợp CPU trong bản 28

Mỗi bộ đọc chạy 12 lượt, mỗi lượt bốn câu tiếng Anh tổng hợp. Tổng cộng 6.739 ký tự cho mỗi bộ. Rust kiểm tra cùng PID, WAV mono PCM 16 bit, tần số lấy mẫu, đỉnh và RMS khác 0. RTF bằng thời gian tổng hợp chia cho thời lượng audio, không gồm tải model. Kokoro dùng bộ cài thử riêng trong thư mục tạm. Supertonic dùng runtime kiểm thử có sẵn. Có tiến trình biên dịch chạy đồng thời. Số đo phục vụ kiểm tra hoạt động, chưa có đánh giá nghe hoặc thử cả cuốn sách.

| Bộ đọc | Tần số | Audio | Tổng hợp | RTF | Nhật ký trong `target/ed28/` |
|---|---:|---:|---:|---:|---|
| Kokoro | 24 kHz | 367,112 s | 170,727 s | 0,465 | `kokoro2.log` |
| Supertonic | 44,1 kHz | 417,958 s | 192,398 s | 0,460 | `supertonic.log` |

## Studio · m6-internal-27

Bản thử Windows x64 chưa ký. Tiếp tục dùng WebApp cho thư viện sản xuất. [Hướng dẫn sửa vai trong Studio](README.md#sửa-vai-và-bằng-chứng-khi-phân-tích).

| Tệp trong `target/packaging/m6-internal-27/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 82909437 | `56ed6bb653ce9de160a4a054bb053530412b364414c34ec0b766d64ebef3d4e2` |
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 48378880 | `e35c57fe2b2cfbad831290d14ce36e436e4d1f83b671b70327191697cf243f06` |
| `engine.private/wizard.exe` | 21742592 | `a2153c5052ce1f3d0ff4ff263c15122f8b5aa20c3eb35832979e0b4b3d63d32d` |
| `payload/Noveloud.exe` | 75278945 | `5ad966c7259c0c93d41ed8bb594c157d25e59eac112d9e13932a4a848b8b4f91` |
| `payload/reader-mcp.exe` | 3030179 | `79c3461cd8d81e813bf1e13ee3f389d04c2775eade5cfd43ea06686e8d35c0bb` |

### Phục hồi phản hồi AI trong Rust

- [Đọc JSON](crates/ai/src/syntax.rs) xử lý dấu phẩy thừa ở cuối và thiếu dấu phẩy giữa hai đối tượng liền nhau khi phân tích, đối chiếu nhân vật và dịch. Giữ nguyên từng byte trong chuỗi. Không nối phần nội dung bị cắt. Từ chối khóa trùng kể cả khi viết bằng mã thoát Unicode. [Thử HTTP thường và SSE](crates/ai/tests/repair.rs) với tiếng Việt, chữ Nhật, emoji, dấu ngoặc trong lời thoại và phản hồi vượt giới hạn đầu ra.
- [Sửa vai](crates/ai/src/repair.rs) áp dụng cho phân tích Native có POV cố định. Chỉ cho sửa người nói hoặc cặp loại và mã người nghe của đoạn có lỗi. Tối đa sáu câu, mỗi câu tối đa 1.200 ký tự. Danh sách vai tạm rút gọn bỏ trích đoạn minh chứng. Không đưa ngữ cảnh sửa tay vào yêu cầu sửa. Kiểm tra lại schema, mã nhân vật, bằng chứng và phạm vi chương sau khi ghép. Chưa hỗ trợ sửa riêng từng trường chứng cứ, đổi biên nhập nhằng hoặc xử lý bản nháp Python.
- [Nhật ký](crates/ai/src/journal.rs) bổ sung ba cột có thể để trống trong `ai_attempts` trên workspace Native. Bản nháp có mã băm gắn với lần gửi, dữ liệu đầu vào và nội dung yêu cầu sửa. Quyền sửa và quyền gửi lại toàn bộ tách riêng. Bản nháp là dữ liệu riêng tư trong bản sao lưu. Không thay đổi schema `project.db` hay `token-usage.db`.
- [Thử gián đoạn](crates/pipeline/tests/offline.rs) bằng máy chủ giả. Sau quét và phân tích, mất kết nối trong lần sửa đầu, mở lại, chặn mã phê duyệt cũ và chỉ gửi yêu cầu sửa khi có phê duyệt mới. Lịch sử phân tích gồm `invalid`, `uncertain`, `done`. Mở lại sau khi tắt máy chủ vẫn khôi phục đúng vai. Chế độ nguyên tác không phát sinh yêu cầu dịch.
- [Kiểm thử Studio](crates/app/src/tests.rs) mở trang phân tích, kiểm tra việc chặn tiếp tục khi thiếu phê duyệt, bấm ô sửa vai và kiểm tra sách mới cùng lịch sử Việt và Anh. Ảnh từ Slint tại `target/ed27/repair-vi.ppm` và `target/ed27/repair-en.ppm`. Trạng thái nút được thử bằng backend kiểm thử phần mềm.

### Kết quả kiểm tra bản 27

- `target/ed27/full.log` ghi 266 kiểm thử Rust đạt, 0 lỗi, 0 bỏ qua, lọc riêng `process_child_helper` và `online_tts_install`. Có thử TTS thật trên CPU và CUDA, FFmpeg, M4B, khôi phục chéo và đọc lại bằng Python. Ca giao diện ban đầu kiểm tra trước khi xử lý sự kiện, đã sửa bài thử và chạy lại toàn workspace. Rustfmt, Clippy toàn workspace với `-D warnings` và Slint Viewer đạt.
- `target/ed27/python.log` ghi 344 kiểm thử Python đạt ở năm tệp `test_script_repair.py`, `test_script_pipeline.py`, `test_request_recovery.py`, `test_chat_client.py`, `test_prompt_wire.py`. Cả 30 tài nguyên script khớp Python. Bài kiểm thử Rust gọi trực tiếp `repair_fields` và `apply_patches` trong môi trường Python của repo, so sánh danh sách trường cho phép và kết quả sau sửa ở 13 trường hợp người nghe. Không gọi API trả phí.
- `target/ed27/pkgtest.log` và `updates.log` ghi 63 kiểm tra đóng gói và 65 kiểm tra cập nhật đạt. ZIP có 699 mục. Chỉ `Noveloud.exe` và manifest thay đổi so với bản 26. Cả hai EXE khớp bản release. `target/ed27/launch.log` ghi 5 lần mở portable, thời gian hiện cửa sổ từ 27,08 đến 78,22 ms, RAM 35,62–35,75 MiB. Không thấy tiến trình con hoặc cổng TCP lắng nghe tại lúc lấy mẫu. Cả 14 tệp mẫu giữ nguyên. Đã kiểm tra khóa bảo trì và cửa sổ chọn model tiếng Việt và Anh.
- Chưa thử với nhà cung cấp AI thật, cài trọn bộ trên Windows sạch hoặc tải mới model qua mạng ở lượt này. Còn 49 trong 414 gói cần rà soát giấy phép. Chưa ký số hoặc phát hành.

## Studio · m6-internal-26

Windows x64, bản thử nội bộ chưa ký. Tiếp tục sử dụng WebApp với thư viện sản xuất. Giữ cách cài một thư mục gốc của bản 25.

| Tệp trong `target/packaging/m6-internal-26/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 82750575 | `bfddad56cec7294e6a01d35f7219b4425ccb5897b9f22797f63e85ad5473e5b6` |
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 48357888 | `6199424ebf882a1cfccaf28a90c3378699c891160e44781ecdb9a00ca6ca1930` |
| `engine.private/wizard.exe` | 21742592 | `9a6442b822edb24e4addce88b19bf1af79bf0e7e812daf418ceba2e4dbb707f5` |
| `payload/Noveloud.exe` | 75120108 | `74329a953cb5881123b7e7c30544749dbad3ff06d89f23c7be432fdd8bac7360` |
| `payload/reader-mcp.exe` | 3030179 | `79c3461cd8d81e813bf1e13ee3f389d04c2775eade5cfd43ea06686e8d35c0bb` |

### Dữ liệu và sản xuất

- [Kiểm thử phục hồi chéo](crates/app/tests/migration.rs) tạo thư viện Python v8, v11 và v12 dưới đường dẫn Unicode. Sao lưu một lần, xác minh, khôi phục ra hai thư mục mới theo chế độ nâng cấp và nguyên trạng. So sánh từng bảng trước khi Python mở lại, riêng v8/v11 được đối chiếu sau khi Python và Rust nâng cấp độc lập. Không thay đổi byte nào ở thư viện đầu vào. Bản sao giữ đúng bản chính 1, bản đang dùng 2, hai tập, sáu chương, bản sửa, giọng khóa, MP3, waveform và cue. Mốc thời gian giả lập dùng để kiểm tra dữ liệu. Hai chương có yêu cầu chưa rõ kết quả vẫn bị chặn. Lịch sử khớp chi tiết ba lần thử gồm 95 token đã báo, một yêu cầu thiếu số liệu và một lần chưa gửi. Chưa chuyển thư viện sản xuất sang chế độ ghi.

- [Đối chiếu nhóm dịch](crates/pipeline/tests/python_continue.rs) dùng dự án Python giả lập đang dừng ở 40/135 đoạn. Python tiếp tục trên bản sao, dừng sau mỗi nhóm. Rust tính lần lượt phạm vi 41–80, 81–107 và 108–135, kiểm tra mã băm, kiểm tra lời sửa ở đoạn 40, 80 và 134. Phản hồi sai thứ tự, thiếu nhóm, thừa nhóm, sai ID hoặc làm thay đổi ngữ cảnh nhóm sau đều bị từ chối. Tệp đầu vào giữ nguyên. Studio chỉ hiển thị số nhóm đã xác minh và phạm vi tiếp theo.
- [Chép bản sửa](crates/storage/src/editing/transfer.rs) chỉ đọc dự án Native riêng một tập, v12, bản 1. Chỉ áp dụng khi người dùng chọn. Studio so khớp SHA-256 tệp gốc, cặp ngôn ngữ, chương và biên Unicode. Chỉ ghi vào giao dịch của sách mới sau khi dịch, giữ kết quả máy và kiểm tra lại nguồn trước khi ghi. Lệch biên dừng trước khi công bố và tạo audio. [Máy chủ giả](crates/app/src/trial_tests.rs) kiểm tra ba chế độ chạy lại, không thấy câu sửa riêng tư trong yêu cầu, và mở lại khi đã ngắt máy chủ. Không thay thế biên nhận hay lịch sử chi phí.
- [Xưng hô](crates/storage/src/editing/direction/address.rs) dùng bảng v12 hiện có. Khóa dự án và sao lưu trước khi thay đổi. Chỉ quy tắc đã duyệt mới có hiệu lực, ưu tiên cảnh hẹp nhất, mốc gần nhất rồi mặc định. Cặp ngược chiều độc lập. [Kiểm thử chéo](crates/storage/tests/editing.rs) mở lại quy tắc do Rust tạo trong Python, đối chiếu thuật ngữ, ghi chú Unicode và phạm vi. Các bản dịch sửa tay vẫn được bảo vệ. Chưa tự đưa quy tắc vào yêu cầu AI hoặc chỉnh phạm vi nhiều đoạn trong Studio.

### Kết quả kiểm tra bản 26

- 256 kiểm thử Rust toàn workspace đạt, 0 lỗi, 0 bỏ qua, lọc 2 mục là tiến trình phụ và tải TTS qua mạng. Kiểm thử tích hợp phục hồi chéo bổ sung chạy riêng đạt. Có thử giọng thật cục bộ trên CPU và CUDA, cùng hành trình máy chủ AI giả → VieNeu → M4B. 251 kiểm thử Python pipeline, xưng hô và nhân vật đạt, 30 tài nguyên script khớp. Thêm 50 kiểm thử Python lịch sử, phiên bản và audio đạt. Hai kiểm thử liên kết tượng trưng bị bỏ qua do Windows thiếu quyền. Đã chạy Clippy toàn workspace, Ruff và Slint Viewer. Không gửi yêu cầu AI trả phí.
- Đã chạy 63 kiểm tra đóng gói và 65 kiểm tra cập nhật Portable. Cài im lặng, sửa chữa và gỡ trên C và D dùng thư mục tạm, khóa HKCU thử nghiệm. Đã mở bộ cài đóng gói với /LANG=vi, chọn tiếng Việt, chọn thư mục, kiểm tra tooltip, lối tắt Desktop và hủy ở bước xác nhận. Chưa cài trọn bộ hoặc tải cả năm model trên máy Windows sạch.
- Đã đối chiếu 699 mục ZIP, 47 giấy phép lồng nhau và 10 cỡ biểu tượng. Còn 49 trong 414 gói cần rà soát. Năm lần mở Portable mất 128,83 / 84,89 / 98,13 / 69,73 / 125,63 ms, dùng 35,62–35,71 MiB khi đang có kiểm thử khác. Không có tiến trình con hoặc cổng TCP lắng nghe. Cả 14 tệp mẫu giữ nguyên.

## Setup · m6-internal-25

[Setup](ui/setup.slint) hiển thị một ô đường dẫn và một nút chọn thư mục. [Trình khởi chạy](crates/setup/src/engine.rs) dùng chung cách xác định vị trí cho cài tương tác và cài im lặng. Với thư mục gốc `D:\Noveloud`, Studio nằm tại `App\Noveloud.exe`, sách trong `Data\Books`, kho TTS trong `Data\TTS\v1` và lối tắt `Uninstall.lnk` ở ngay thư mục gốc. [Inno](packaging/DataRoot.iss) lưu `InstallRoot` và `DataRoot` để dùng lại sau khi gỡ. Sửa chữa tại chỗ bản trước giữ các đường dẫn và nhật ký đã đăng ký. Không tự di chuyển dữ liệu cũ khi chọn nơi khác.

| Tệp trong `target/packaging/m6-internal-25/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 81685980 | `054cf05e2dea7d689d3e87b04a109f7d4a1d76dc670237d7f2123f8ed86d8f2d` |
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 48262144 | `e4520033d4898bb0e8e75f6b3cd3bb83dd68348a6abbf5866021d233b68919e8` |
| `engine.private/wizard.exe` | 21742592 | `116ee83e427d8e126e6459aae44032853b9a21db5bcf117f13006afe8388c0c6` |
| `payload/Noveloud.exe` | 74056400 | `318d3d284c00958183e02b504bf12a5347eb8ad6bb42826a2e6aaf38e53b9671` |
| `payload/reader-mcp.exe` | 3030179 | `79c3461cd8d81e813bf1e13ee3f389d04c2775eade5cfd43ea06686e8d35c0bb` |

- [Kiểm thử cài và gỡ](packaging/check_uninstall.py) dùng Inno, thư mục tạm trên ổ C và D cùng khóa HKCU riêng. Đã kiểm tra cài im lặng, nâng cấp bản cũ, sửa chữa, tên có tiếng Việt và chữ Nhật, hủy, gỡ riêng ứng dụng, gỡ kèm TTS và giữ dữ liệu cá nhân. Đã thử khóa bận, junction, lỗi tệp nhận diện và mã băm sai.
- 255 kiểm thử Rust đạt, không lỗi, không bỏ qua. Hai mục được lọc là tiến trình phụ và kiểm thử tải TTS thật qua mạng. Đã chạy riêng 9 kiểm thử Setup, kiểm tra 14 ngôn ngữ, Clippy, Ruff, Slint Viewer, 63 kiểm tra đóng gói và 65 kiểm tra cập nhật Portable bằng dữ liệu giả lập.
- Bộ cài đã đóng gói mở bằng tiếng Anh với `/LANG=vi`. Đã chọn tiếng Việt, nhập `D:\Noveloud`, xem tooltip, bật tắt lối tắt Desktop và hủy tại màn hình xác nhận. Đã kiểm tra 699 mục ZIP, mã băm, hai tệp thực thi và 47 tệp giấy phép lồng nhau. Còn 49 trong 414 gói cần rà soát.
- Năm lần mở Portable mất 79,78 / 36,51 / 26,52 / 36,65 / 43,03 ms, dùng 35,47–35,54 MiB bộ nhớ. Không có tiến trình con hoặc cổng TCP lắng nghe. Cả 14 tệp thử giữ nguyên.
- Đây là bản thử nội bộ chưa ký. Chưa xác minh toàn bộ vòng đời trên Windows sạch hoặc tải cả năm model qua bộ cài. WebApp vẫn dùng cho thư viện sản xuất.

## M4 sau bản 24 · Đối chiếu nhóm dịch còn thiếu

Thay đổi này nằm trong mã nguồn sau khi đóng gói bản 24. [Bộ kiểm tra checkpoint](crates/pipeline/src/python_checkpoints/inspect.rs) đối chiếu biên Unicode, thứ tự nhóm, mã băm và kết quả đã ghi trong hai bảng `work` và `script_chunks`. Một kết quả bị mất không được xem là nhóm chưa gửi.

[Kiểm thử đối chiếu](crates/pipeline/tests/python_continue.rs) cho Python tiếp tục một bản sao bằng một phản hồi giả duy nhất. Rust dùng lại 32 đoạn đầu và kiểm tra phản hồi của 33 đoạn cuối. Cả 65 đoạn khớp, gồm câu đã sửa tay có emoji. Trạng thái tạm dừng và nội dung tệp nguồn giữ nguyên. Đã thử thiếu, dư, sai mã băm, sai ID, sai lượt chạy và chương chưa rõ kết quả. 21 kiểm thử của `reader-pipeline`, 216 kiểm thử Python và 30 tệp tham chiếu đều đạt. Clippy toàn workspace và Ruff đạt.

Chức năng xem thử chỉ trả văn bản trong bộ nhớ. Chưa có luồng gửi yêu cầu trả phí, công bố kết quả hay ghi biên nhận Python từ Studio. Cần đối soát lịch sử tính phí, xác nhận phạm vi và có phương án khôi phục trước khi mở luồng này.

## Setup · m6-internal-24

Noveloud dùng logo mới trên Studio, Setup, trình quản lý model và trình gỡ. Cài mới dùng `%LOCALAPPDATA%\Programs\Noveloud`. Tên tệp Studio trong bộ cài và ZIP là `Noveloud.exe`. Các khóa nhận diện bản cài và vị trí dữ liệu cũ vẫn có hiệu lực. [Quy tắc nâng cấp](packaging/LegacyBrand.iss) chỉ dọn bản Studio 20–23 đã xác minh mã băm khi cài cùng thư mục. Lối tắt cũ phải khớp cả đích lẫn tham số.

| Tệp trong `target/packaging/m6-internal-24/` | Byte | SHA-256 |
|---|---:|---|
| `Noveloud-0.1.0-alpha.1-internal-setup.exe` | 48.399.360 | `322f20535ca4d47114a41e23e8645104ddd1c859591827fc91a18aeb1d70859a` |
| `Noveloud-0.1.0-alpha.1-internal-portable.zip` | 81.686.858 | `26d64b6368339204a2373dc9869552db7cc63d22a03dd12dd28819a2dd5789c0` |
| `payload/Noveloud.exe` | 74.057.384 | `32ab8bb307a602de4cbaea5a20e72ac4cb0341f975f488183a6e8dbc93f8e734` |
| `payload/reader-mcp.exe` | 3.030.179 | `79c3461cd8d81e813bf1e13ee3f389d04c2775eade5cfd43ea06686e8d35c0bb` |

- Đã mở Setup đóng gói với `/LANG=vi`, xác nhận trang đầu bằng tiếng Anh, chọn tiếng Việt, nhập thư mục ứng dụng ở ổ C và dữ liệu ở ổ D. Đã thử lựa chọn Desktop ở cả hai bước, mở hướng dẫn model và hủy tại trang xác nhận. Đã kiểm tra ảnh Slint của 14 ngôn ngữ.
- [Kiểm thử nâng cấp và gỡ](packaging/check_uninstall.py) dùng tệp giả, khóa đăng ký riêng và thư mục tạm. Đã kiểm tra việc giữ lối tắt sửa đích, đổi ổ, sửa chữa im lặng, hủy, khóa bận, junction, hai phạm vi gỡ, sai dấu nhận diện dữ liệu và hỏng trình gỡ.
- 251 kiểm thử Rust đạt, không có lỗi. Hai mục được lọc là `process_child_helper` và `online_tts_install`. OmniVoice tạo 59.520 khung âm thanh ở mỗi lượt CPU và CUDA. Đã chạy định dạng, Clippy, Ruff, Slint Viewer, 62 kiểm tra đóng gói và 65 kiểm tra cập nhật Portable, gồm cả tên EXE cũ và quay lui.
- Cả 699 mục ZIP đều qua kiểm tra. Hai EXE khớp bản biên dịch. Năm lần mở Portable giữ nguyên 14 tệp mẫu. Đã xác minh mười kích thước biểu tượng trong Studio, Setup, trình gỡ và MCP. Tệp trình gỡ thử nghiệm và tệp đóng gói chỉ khác dấu thời gian và checksum PE.
- Gói chưa ký. Còn 49 trong 414 gói Cargo cần rà soát. Chưa kiểm chứng cài đặt trọn vòng đời trên Windows sạch hoặc tải cả năm model trong cùng cửa sổ Setup với thư mục dữ liệu tùy chọn.

## Setup · m6-internal-23

[Setup](ui/setup.slint) có hai đường dẫn độc lập. [Studio và trình quản lý TTS](crates/data_location.rs) dùng chung vị trí dữ liệu của tài khoản Windows. [Inno](packaging/DataRoot.iss) lưu vị trí sau khi xác nhận, kiểm tra thư mục và giới hạn việc xóa model trong kho TTS đã xác minh. Đổi đường dẫn giữ nguyên dữ liệu cũ. Gói hiện tại chưa ký.

| Tệp trong `target/packaging/m6-internal-23/` | Byte | SHA-256 |
|---|---:|---|
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 48.117.760 | `62e1db8bcd7145a747f66bb12de4e16ae2bac5d20011769c588c1476730b6fee` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 81.591.460 | `059915a7de3d1bf6dd47051a5c090c460b1fdea5a5e4a7f98f6723569642a845` |
| `payload/reader-mcp.exe` | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |
| `payload/story-audiobook-native.exe` | 74.002.363 | `246342a2a0df71374fd8f044e0a2d252ff7c3a6cde3ac0ceb1c7c892b913afd4` |

- Đã mở bản đóng gói và nhập đường dẫn ứng dụng trên ổ C và dữ liệu trên ổ D. Xác nhận cả hai đường dẫn, tooltip, lựa chọn Desktop và model rồi hủy trước khi cài. Đã kiểm tra bố cục 560 × 410 và 14 ngôn ngữ bằng Slint.
- [Kiểm thử cài và gỡ](packaging/check_uninstall.py) dùng thư mục tạm, khóa HKCU riêng và dữ liệu giả. Đổi ổ D sang C rồi trở lại, cài sửa chữa im lặng và đọc lại bằng Rust đều đúng. Đã thử tên có tiếng Việt và chữ Nhật, đường dẫn chồng lấn, thư mục có dữ liệu khác, junction, khóa bận, sai mã băm đường dẫn, sai tệp nhận diện, giữ sách và hai phạm vi gỡ. Khóa thử nghiệm đã được dọn.
- 251 kiểm thử Rust đạt, hai trường hợp lọc riêng. Sao lưu workspace bỏ qua `TTS/v1` và giữ sách trùng tên TTS. Đã chạy Clippy, Ruff, Slint Viewer, 59 kiểm tra đóng gói, 64 kiểm tra cập nhật, kiểm tra 699 mục ZIP và năm lần mở portable. 14 tệp mẫu giữ nguyên.
- Chưa thực hiện cài trọn gói trên Windows sạch hay tải đủ năm model vào thư mục tùy chọn bằng bản đóng gói. Không tự chuyển kho model cũ hoặc dữ liệu WebApp.

Các mục dưới đây là lịch sử kiểm thử. Thư mục đóng gói hiện chỉ giữ bản 23.

## Setup · m6-internal-22

[Setup](ui/setup.slint) bật sẵn **Tạo lối tắt StoryAudiobook trên Desktop** khi cài tương tác. Bước chọn thư mục và bước xác nhận dùng chung một lựa chọn. Người dùng có thể đổi lại trước khi cài. Cài im lặng giữ quy tắc chọn tác vụ của Inno.

| Tệp trong `target/packaging/m6-internal-22/` | Byte | SHA-256 |
|---|---:|---|
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 81.690.451 | `7a968a2cbc24cc1fd0feda30d92b9bea486c39e93dcf6738e15c83faa48fddab` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 48.017.920 | `815ef12e862aaabbfb8339e83778629fdc77933ed076db0d414998df22c76b37` |
| `payload/story-audiobook-native.exe` | 74.101.722 | `b923918588b344c433f9bfeca1fd3deb9224c8dd974a0ad4bae5095d96bb8209` |
| `payload/reader-mcp.exe` | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |

- [Kiểm thử cửa sổ](crates/setup/src/tests.rs) đã xác nhận đổi lựa chọn bằng chuột và phím cách, quay lại và bố cục 560 × 410. Sáu kiểm thử Setup và gỡ ứng dụng đều đạt.
- [Kiểm thử Inno](packaging/check_setup.py) dùng quy tắc tạo lối tắt của bộ cài, chuyển đích sang Desktop tạm. Khi bật, Windows tạo đúng một tệp .lnk trỏ tới Studio ở thư mục cài, không kèm tham số. Không có lối tắt khi bỏ chọn ở một trong hai bước hoặc khi cài im lặng trên thư mục mới. Đã mở bộ cài đóng gói, thử bật và tắt ở cả hai bước rồi hủy ở bước xác nhận. Chưa cài trọn gói trên Windows sạch.
- 247 kiểm thử Rust đạt, hai trường hợp lọc riêng. Đã kiểm tra gỡ ứng dụng trên dữ liệu thử, 57 kiểm tra đóng gói, 64 kiểm tra cập nhật và 699 mục ZIP. Năm lần mở portable giữ nguyên 14 tệp mẫu. Gói chưa ký.

## Setup · m6-internal-21

[Trình gỡ Slint](ui/removal.slint) dùng chung bố cục, hình hải đăng, nút bấm, tooltip, thanh tiến độ và chế độ giảm chuyển động với Setup. [Phần điều khiển](crates/setup/src/removal.rs) chạy từ thư mục tạm. [Inno](packaging/Uninstall.iss) kiểm tra SHA-256 trước khi chạy, quản lý nhật ký và thực hiện việc gỡ. Hai bước chọn và xác nhận nằm trong cùng cửa sổ. Chuyển về chỉ gỡ ứng dụng hoặc bấm Quay lại sẽ bỏ xác nhận xóa model. Gỡ im lặng giữ kho TTS.

| Tệp trong `target/packaging/m6-internal-21/` | Byte | SHA-256 |
|---|---:|---|
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 81.690.386 | `16eaf65ed21b38ee9134f0c799dceb14330f61b772728f3616a54090ad4aae40` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 48.026.624 | `2dfc6dbda9e423bbd616252aa30fc4c73d553f51061f3d8bdf747e24cbc0848e` |
| `payload/story-audiobook-native.exe` | 74.101.722 | `c9d20172a99badf18060aa9e3b2734c27c9043075c94fd2145f7db9744e6c357` |
| `payload/reader-mcp.exe` | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |

- Bản cài mới chỉ có lối tắt **Uninstall** tại thư mục chính, đặt các tệp hỗ trợ trong **Maintenance**. Bản nâng cấp giữ nguyên vị trí nhật ký cũ để Inno nối tiếp danh sách tệp cần gỡ, đặt thuộc tính ẩn cho đúng EXE và DAT do Inno chọn. Explorer có thể hiện lại chúng nếu bật hiển thị tệp ẩn. Không xóa các tệp này thủ công.
- Lưu mã ngôn ngữ người dùng chọn khi cài vào `SetupLanguage`. Sửa chữa im lặng giữ mã trước đó. Nếu thiếu hoặc không hợp lệ, dùng ngôn ngữ Inno rồi tiếng Anh. Bản cũ chỉ lưu vi hoặc en. Chạy Setup 21 vào cùng thư mục và chọn lại ngôn ngữ để cập nhật. [Danh mục](ui/removal-locales.json) có 14 ngôn ngữ, dùng chung nhãn điều hướng và phông chữ với Setup.
- [Kiểm tra Windows](packaging/check_uninstall.py) dùng Inno thật và Slint trong thư mục tạm, chuyển hướng hai lối tắt, mô phỏng giá trị registry bằng tệp. Kiểm tra nâng cấp có tệp chỉ tồn tại trong nhật ký cũ, sửa chữa, hủy trước và sau bước xem lại, hai phạm vi gỡ, chế độ im lặng, thiếu kho TTS, Python cài dở, khóa bận, junction và đích bên ngoài, mở trực tiếp chương trình nội bộ và từ lệnh tương ứng Windows Settings. Đã đối chiếu đích và tham số của hai lối tắt. `target/s21remove4.log` ghi kết quả 11 tình huống chính, 6 lượt đổi ngôn ngữ khi cài sửa chữa, mã ngôn ngữ sai và trình gỡ bị thay đổi. Ảnh tại `target/uninstall-cu56_k_c/`. Mã giao diện đã thử khớp bản đưa vào gói ngoài dấu thời gian và tổng kiểm tra PE.
- Lượt chạy song song với bộ cài mô phỏng ở `target/s21remove.log` đã bị chặn bởi kiểm tra Studio đang chạy. Cửa sổ báo đúng lỗi, ứng dụng thử vẫn còn. Lượt riêng giữ nguyên điều kiện kiểm tra. Bài thử đợi bản sao tạm của Inno dọn xong thư mục sau khi tiến trình chính thoát.
- `target/s21full.log` ghi 247 kiểm thử Rust đạt, không lỗi. Lượt này lọc tiến trình hỗ trợ và kiểm thử cài model qua mạng. OmniVoice CPU và CUDA cùng tạo 59.520 khung âm thanh. Ảnh 5 trạng thái trình gỡ ở 560 × 410 cho 14 ngôn ngữ trong `target/setup21/`. Slint Viewer, Rustfmt, Clippy nghiêm ngặt và Ruff đạt. `target/s21setupwin.log` ghi kết quả Setup một cửa sổ với trình mô phỏng VI/EN/JA và chế độ im lặng.
- `target/s21pkg.log` ghi 57 kiểm tra đóng gói và 64 kiểm tra cập nhật đạt. `target/s21pack3.log` xác nhận mã băm, bộ cài nhúng, 699 mục ZIP, 5 lần khởi động portable và 14 tệp thử giữ nguyên. So với bản 20, ZIP chỉ đổi hướng dẫn và manifest. Đã mở bộ cài cuối, chọn tiếng Việt, kiểm tra hướng dẫn model và hủy trước bước xem lại.
- Chưa ký số. Chưa thử trọn quy trình cài đặt và gỡ sản phẩm trên Windows sạch hoặc đăng ký thực trong Settings và Start. Cần kiểm duyệt bản dịch, máy thiếu phông chữ và trình đọc màn hình. Hộp thoại riêng của hệ điều hành có thể dùng ngôn ngữ Windows.

## Setup · m6-internal-20

Cửa sổ [Setup](ui/setup.slint) giữ nguyên từ lúc chọn ngôn ngữ đến khi hoàn tất. Inno xác minh SHA-256 của Studio và chạy [tiến trình TTS nền](crates/app/src/setup_worker.rs) với `--setup-tts` và `SW_HIDE` dưới RedirectionGuard. Nhánh này không khởi tạo cửa sổ Slint. Cài thêm từ Studio hoặc Start vẫn dùng trình quản lý riêng. Chế độ im lặng bỏ qua tải model.

| Tệp trong `target/packaging/m6-internal-20/` | Byte | SHA-256 |
|---|---:|---|
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 81.690.232 | `98ec5f0adc7badca29e3ef7fd5867619ee086d52a4e9620d36d1785ee1377ad3` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 41.085.952 | `daf5c5aa093f408c53f4bdd408f8c0a558d46bbc61b36654279bf246ff5d9538` |
| `payload/story-audiobook-native.exe` | 74.101.722 | `c9d20172a99badf18060aa9e3b2734c27c9043075c94fd2145f7db9744e6c357` |
| `payload/reader-mcp.exe` | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |

- [Kênh tiến độ](crates/setup_channel.rs) dùng thư mục tạm theo phiên. Chỉ truyền chỉ số model, bước xử lý, số byte, trạng thái lỗi và quyết định của người dùng. Mất khóa phiên sẽ yêu cầu hủy. Trình cài giải phóng khóa kho TTS khi chờ lựa chọn. Khi thử lại, trình cài kiểm tra các mục đã chọn và bỏ qua các mục còn nguyên vẹn.
- Số MB và phần trăm áp dụng cho phần tải tệp model có tổng dung lượng xác định. Khi chuẩn bị Python, cài phụ thuộc, giải nén hoặc kiểm tra, Setup dùng thanh động. Hủy khi cài TTS cho phép **Thử lại** hoặc **Cài sau**. Ứng dụng và các model đã cài thành công được giữ lại.
- [Kiểm tra Windows](packaging/check_setup.py) dùng Inno tạm và trình mô phỏng không tạo đăng ký, kiểm tra cùng cửa sổ Setup, không có cửa sổ worker hiển thị tại điểm lấy mẫu. Thử tiếng Việt với Hủy → Thử lại, tiếng Anh với lỗi PyPI → Cài sau, tiếng Nhật với cài thành công và chế độ im lặng. Xem `target/s20win.log`, `target/s20window.log` và ảnh trong `target/setup-check-ltz2o_1q/`.
- Thử tải eSpeak NG thật qua Setup tạm với lựa chọn tiếng Việt, dùng bản kiểm thử Rust trong Inno có RedirectionGuard. Python, thư viện, tải tệp, giải nén, xác minh, khởi động worker và trạng thái sẵn sàng đã chạy trong kho thử riêng. Xem `target/s20smoke.log` và ảnh trong `target/setup-check-622b8kpd/`. Bản thử này không tạo đăng ký ứng dụng.
- `target/s20retest.log` ghi 245 kiểm thử Rust đạt, 0 lỗi. Loại riêng tiến trình hỗ trợ và kiểm thử mạng khỏi lượt hồi quy. OmniVoice CPU và CUDA mỗi lượt tạo 59.520 khung âm thanh. Rustfmt, Clippy với `-D warnings`, Ruff và Slint Viewer đạt. Kiểm tra ảnh tiến độ và thử lại ở 560 × 410 trong 14 ngôn ngữ. Chín ca gỡ cài đặt cô lập đạt.
- `target/s20deliver.log` ghi 55 kiểm tra đóng gói và 64 kiểm tra cập nhật đạt. Lượt đầu `target/s20package.log` không nhận đúng lý do từ chối chữ ký trong lúc chạy kiểm thử TTS. Đối chiếu riêng đúng tệp và chạy lại toàn bộ không sửa điều kiện kiểm tra đều đạt. Đã xác minh SHA-256, engine nhúng, 699 mục ZIP và khớp hai EXE với bản release. Năm lần mở portable giữ nguyên 14 tệp thử, không thấy tiến trình con hoặc cổng TCP lắng nghe tại lúc lấy mẫu. Đã mở EXE Setup đóng gói, chọn tiếng Việt, kiểm tra hướng dẫn OmniVoice và dung lượng tải, rồi hủy trước bước xem lại.
- Bộ cài nội bộ chưa ký. Chưa cài sản phẩm trên máy chính, chưa nghiệm thu trọn vòng đời trên Windows sạch hoặc tải đủ cả năm model qua cửa sổ mới.

## Setup · m6-internal-19

[Setup và Studio](crates/setup_locale.rs) dùng chung thông tin năm model. Rê chuột lên tên hoặc nút ⓘ để xem mục đích sử dụng, ngôn ngữ trong gói CPU và ước tính cấu hình. Bấm ⓘ để xem thêm model gốc, tần số lấy mẫu, hỗ trợ nhân bản giọng và thông tin kiểm tra hoặc sửa trong Studio. [Bảng đối chiếu](README.md#chọn-bộ-đọc-tts) liên kết tới tài liệu gốc. Việc đổi hướng dẫn không thay đổi giọng, model được cài hay điều kiện cài đặt.

| Tệp trong `target/packaging/m6-internal-19/` | Byte | SHA-256 |
|---|---:|---|
| Setup EXE | 40.849.920 | `a0eb3d5e15297a0996cab3a4799f68162b027eee911022e72eeac852ca13f9e4` |
| Portable ZIP | 81.653.377 | `60ebf7abc4ade809259c660f63d1897d1f669859f5b2423f3ce7f75cd49d1802` |
| story-audiobook-native.exe | 74.064.946 | `e81d0fd64d1d71930d1f4fc1b41ea7ec74150762720df04cfb92fb319f16b83b` |
| reader-mcp.exe | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |

- [Kiểm thử Setup](crates/setup/src/tests.rs) kết xuất 70 cặp ảnh của năm model ở 14 ngôn ngữ tại 856 × 600. Phần xem nhanh cao 176–243 px, phần chi tiết 247–358 px. Kiểm tra lề tối thiểu 12 px, khoảng trống sau dòng cuối và vị trí nút khi rê chuột. Xem `target/setup19/` và `target/s19tipscheck.log`.
- [Kiểm thử cửa sổ TTS](crates/app/src/model_setup.rs) đối chiếu ngôn ngữ với manifest CPU, giữ lựa chọn và thử cửa sổ 490 × 420. Thử Tab, Enter, phím cách, Esc, bấm chuột và rê chuột sau khi đóng bằng bàn phím. Đã sửa trường hợp lần rê chuột đầu tiên bị bỏ qua.
- 242 kiểm thử Rust đạt, lọc hai ca gồm chương trình phụ và tải trực tuyến. OmniVoice CPU và CUDA mỗi bên tạo 59.520 khung mẫu. Rustfmt, Clippy nghiêm ngặt, Ruff và Slint Viewer đạt. Xem `target/s19full.log` và `target/s19clippy.log`.
- [Kiểm tra tích hợp](packaging/check_setup.py) xác nhận chế độ im lặng bỏ qua tải, mở và đóng ⓘ giữ nguyên tham số vi, en, ja cùng danh sách model. Chín ca gỡ trên dữ liệu tạm, 54 kiểm tra đóng gói và 64 kiểm tra cập nhật portable đạt. Đã đối chiếu SHA-256, bộ cài nhúng và 699 mục ZIP, mở portable 5 lần và giữ nguyên 14 tệp mẫu. Xem `target/s19win.log`, `target/s19guidewin.log`, `target/s19remove.log`, `target/s19package.log` và `target/s19pack.log`.
- Đã mở EXE đóng gói, bấm ⓘ cho OmniVoice và mục tải xuống, đóng bằng Esc, thử Kokoro ở 560 × 410 và đóng trước khi cài. Hộp chi tiết OmniVoice trong cửa sổ Studio 490 × 420 nằm ở (49, 12)–(429, 332). Xem `target/setup19/actual-*.png`. Đã kiểm tra hover bằng Slint. Thử tự động bằng thông điệp Windows trên bộ cài giả lập cho kết quả không ổn định khi con trỏ ở ngoài cửa sổ.
- Bản thử nội bộ chưa ký. RAM, VRAM và chỗ trống là ước tính cho từng model. Chưa đo mức tối thiểu, thử cài trọn gói trên Windows sạch, tải model qua bộ cài này hoặc kiểm tra toàn bộ bản dịch với người bản ngữ. Setup chỉ cài gói CPU. GPU cần môi trường riêng.

## Setup · m6-internal-18

Màn hình đầu của [Setup](ui/setup.slint) dùng tiếng Anh và chọn sẵn **English** trong [ComboBox](ui/select.slint). **Continue** áp dụng ngôn ngữ đã chọn cho bộ cài và tiến trình TTS, bao gồm lỗi và thử lại. Quay lại vẫn giữ lựa chọn. Studio và trình gỡ tiếp tục dùng tiếng Việt hoặc tiếng Anh. Các hộp thoại hệ thống có thể theo ngôn ngữ Windows.

| Tệp trong `target/packaging/m6-internal-18/` | Byte | SHA-256 |
|---|---:|---|
| Setup EXE | 40.901.632 | `26086dc4b82a3639bd674f7061e2ed1ac7a5c5dbea3d4472c938fe2463dbc529` |
| Portable ZIP | 83.877.237 | `d947810b665239c831571f8f5ec03030b51e621a834ee708efab0c0185a8025f` |
| story-audiobook-native.exe | 76.288.768 | `b089f1c16c386086c1acd5999e007420e3ecad56a582408d3bc692d177e60bc0` |
| reader-mcp.exe | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |

- [Kiểm thử Slint](crates/setup/src/tests.rs) dùng bàn phím chọn lần lượt 14 ngôn ngữ, tìm kiếm, Escape, quay lại và kiểm tra 31 tổ hợp model. Đo màu chữ và nền của ô đường dẫn trước khi bấm vào ô, khi sửa và sau khi rời ô. Ảnh kết xuất phát hiện phông dự phòng bị thiếu chữ Trung giản thể. Đã đổi sang Microsoft YaHei UI và kiểm tra nhãn nút tiếp tục trên cả 14 bản. Xem `target/setup18/` và `target/s18final.log`.
- [Kiểm tra tích hợp](packaging/check_setup.py) xác nhận chế độ im lặng bỏ qua tải, giao diện tương tác truyền đúng mã vi, en, ja và danh sách model sang chương trình ghi tham số tạm. Chín ca gỡ trên dữ liệu tạm đạt. Xem `target/s18gui.log` và `target/s18uninstall.log`.
- 240 kiểm thử Rust đạt, lọc hai ca gồm chương trình phụ và tải trực tuyến. OmniVoice cục bộ trên CPU và CUDA mỗi bên 59.520 khung mẫu. Đã kiểm tra thử lại TTS tiếng Nhật, giữ lựa chọn và che lỗi riêng tư. Rustfmt, Clippy nghiêm ngặt, Ruff, Slint Viewer, 54 kiểm tra đóng gói và 64 kiểm tra cập nhật portable đạt. Xem `target/s18all.log`, `target/s18lint2.log` và `target/s18pkgtests.log`.
- Đã mở EXE đóng gói với `/LANG=vi`. Màn hình đầu chọn English. Vùng đo bên trong ô đường dẫn có 200 điểm ảnh tối và 6.054 điểm ảnh sáng ở cả hai trạng thái. Đã chuyển sang tiếng Việt, thử chặn lựa chọn model trống, chọn VieNeu và OmniVoice rồi đóng trước bước xác nhận. Ảnh `actual-blur.png` và `actual-focus.png` đã che một phần đường dẫn.
- Đã kiểm tra 699 mục ZIP, mã SHA-256, Inno nhúng, 5 lần mở portable và 14 tệp mẫu giữ nguyên. Xem `target/s18pack.log`.
- Bản thử nội bộ chưa ký. Chưa chạy trọn vòng đời cài đặt trên Windows sạch, tải model thật qua Setup 18, kiểm tra máy thiếu phông ngôn ngữ hoặc nhờ người bản ngữ rà soát toàn bộ bản dịch.

## Setup Slint · m6-internal-17

[Setup](ui/setup.slint) dùng chung các thành phần Slint của Studio gồm Action, CheckBox, LineEdit, Info, ProgressIndicator, Effects và [ModelRow](ui/model-row.slint). Cửa sổ chọn ngôn ngữ cũng là màn hình chào. Không chọn sẵn ngôn ngữ và model. Ba bước tiếp theo là tùy chọn cài đặt, chọn model và xác nhận. Trình gỡ giữ giao diện Inno của bản 16.

| Tệp trong `target/packaging/m6-internal-17/` | Byte | SHA-256 |
|---|---:|---|
| Setup EXE | 40.626.176 | `3826ca334cf9c72a53e00fbabb7b2d7dd834f9e8e351adb81b50c763de6e2314` |
| Portable ZIP | 83.440.203 | `a48cfb61471a01953a696c07f832da23454b25eca0a24463f4a57c2d152c77c7` |
| Studio EXE | 75.851.873 | `1d6149d4c705234832060afc5e6d9ff9857fa1919a6ed3ab1a12db76d2dadf4a` |
| reader-mcp.exe | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |

- Mở EXE đã đóng gói với `/LANG=en`, xác nhận cả hai ngôn ngữ trống, chọn tiếng Việt và kiểm tra không thể tiếp tục khi chưa chọn model. Chọn VieNeu và OmniVoice, kiểm tra tổng 4,536 GB rồi đóng trước bước xác nhận. Ảnh thực tế ở `target/setup17/actual-language.png` và `actual-models.png`.
- [Thử tích hợp](packaging/check_setup.py) dùng EXE Slint với Inno và chương trình ghi tham số tạm thay Studio. Đạt chế độ im lặng, tiếng Việt với VieNeu và eSpeak, tiếng Anh với VieNeu và OmniVoice, lựa chọn lối tắt và trạng thái TTS chưa xong. Chín ca [gỡ cài đặt](packaging/check_uninstall.py) đạt trên dữ liệu tạm. Xem `target/s17gui3.log` và `target/s17uninstall.log`.
- 237 kiểm thử Rust đạt, hai ca lọc gồm chương trình phụ và tải model trực tuyến. Tổng hợp OmniVoice cục bộ trên CPU và CUDA mỗi bên 59.520 khung mẫu. Đã chạy lại hai kiểm thử của Setup sau chỉnh sửa trợ năng và vị trí cuộn, kiểm tra cả 31 tổ hợp model, ảnh 856 × 600 và 560 × 410, hiệu ứng và giảm chuyển động. Rustfmt, Clippy nghiêm ngặt, Ruff và Slint Viewer đạt. Xem `target/s17all.log` và `target/s17lint.log`.
- 53 kiểm tra đóng gói, 64 kiểm tra cập nhật, 699 mục ZIP, 5 lần mở portable, 14 tệp mẫu không đổi. Xác minh Inno, mã băm Studio, ba font và ảnh hải đăng trong EXE. Xem `target/s17pkgfinal.log` và `target/s17pack.log`.
- Chưa cài toàn bộ sản phẩm hay thử nâng cấp và gỡ trên Windows sạch. Chưa tải lại model thật qua Setup 17. Bản nội bộ chưa ký. Danh mục bản quyền đã bao gồm trình cài, 49/414 gói cần rà soát.

## Gỡ cài đặt · m6-internal-16

Bản 16 thêm lối tắt **Uninstall** trong thư mục cài và **Uninstall StoryAudiobook** ở Start. Cả hai dùng trình gỡ Inno đã đăng ký. Hộp chọn dùng ngôn ngữ đã chọn khi cài. Xác nhận cuối của Inno có thể theo ngôn ngữ Windows. Mặc định chỉ gỡ ứng dụng. Xóa các bộ đọc CPU dùng chung với bản portable yêu cầu chọn riêng và đánh dấu xác nhận. Thư mục giọng tự tạo, sách, bản ghi và cấu hình nằm ngoài danh sách xóa. Tệp khóa và thư mục gốc của kho TTS có thể còn lại.

| Tệp trong `target/packaging/m6-internal-16/` | Byte | SHA-256 |
|---|---:|---|
| Setup EXE | 18.434.765 | `ebcd5439d386ca8e26bc7d80d7024e1a35e28567f4f7e4a06827c19068180ac4` |
| Portable ZIP | 83.443.754 | `faa4968f9b06561bc50945089c12f3f99ba2df0592a2cd2c4fa8abb2c29aae39` |

- [Kiểm thử gỡ](packaging/check_uninstall.py) chạy trình gỡ Inno thật trên ứng dụng mẫu không đăng ký Windows, có thư mục riêng và dữ liệu giả. Đạt 9 ca gồm thiếu kho, kho cài dở, hủy chọn, từ chối xác nhận cuối, khóa đang dùng, junction thay thư mục model, giữ model, gỡ im lặng và xóa model. Kiểm tra đích của lối tắt, cả hai ngôn ngữ và dữ liệu bên ngoài junction lồng trong Python. Nhật ký `target/s16gui.log`.
- Đạt 53 kiểm tra đóng gói, 64 kiểm tra cập nhật, 5 lần mở portable và 14 tệp mẫu không đổi. Kiểm tra 699 mục ZIP, chỉ hướng dẫn và manifest thay đổi so với bản 15. Studio và MCP trùng mã băm bản 15. Nhật ký `target/s16pkgtests.log` và `target/s16pack.log`.
- Mở Setup đã đóng gói, kiểm tra không chọn sẵn ngôn ngữ rồi hủy trước màn hình chào. Chưa cài và gỡ toàn bộ sản phẩm trên Windows sạch, kiểm tra tích hợp Start và Windows Settings hoặc thử lại model thật. Bộ cài chưa ký.

## Python và TTS · m6-internal-15

Trong Setup 14a, Windows có thể báo “Could not install OmniVoice (Python)” ngay sau khi cài ứng dụng. Nhật ký Inno xác nhận ứng dụng đã cài xong. Khi chạy dưới RedirectionGuard, uv 0.13.15 trả mã 2 với lỗi Windows 448 khi truy cập junction của Python 3.12. Chạy cùng lệnh ngoài Setup không tái hiện lỗi. Chỉ truyền đường dẫn tuyệt đối vẫn khiến uv ghi junction vào `pyvenv.cfg`.

Bản 15 dùng trực tiếp Python 3.12.16 sau khi xác minh mã băm EXE và DLL. Trình tạo môi trường dùng thư mục tra cứu trống để giữ đường dẫn đúng phiên bản. Khi tải mới, chỉ chấp nhận ngoại lệ tạo liên kết với đúng thông báo, mã thoát và mã lỗi nêu trên rồi kiểm tra cả hai tệp. Giữ nguyên RedirectionGuard, xác minh wheel, model và điều kiện nạp worker trước khi kích hoạt. Không sửa thư mục Python, model hay giọng của người dùng trong quá trình kiểm thử.

| Tệp trong `target/packaging/m6-internal-15/` | Byte | SHA-256 |
|---|---:|---|
| Setup EXE | 18.432.440 | `dcaccee4b4cb5846fabadc59da4ab71265d23194d8d30608241b300f30103fea` |
| Portable ZIP | 83.443.531 | `c93131d8c72f239c80768ec7c7743346f9deb2e3a7cb73759cf26c46720a61b6` |
| Studio EXE | 75.856.005 | `4350173e773c5ff08fbb7fcfa210ea9f9cafce67cf814978ac8f3a0183b57887` |
| reader-mcp.exe | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |

- `target/s15red.log` tái hiện lỗi bản cũ ở bước Python chung trên eSpeak. [Kiểm thử Inno](packaging/Test-SetupTts.ps1) xác nhận RedirectionGuard đang thực thi. Hai lần cài CPU riêng biệt trong thư mục tạm đã tải, kiểm tra và nạp eSpeak NG và OmniVoice thật. Cả hai đều qua lần gọi cài thứ hai mà không tải lại. Xem `target/s15espeak.log` và `target/s15omnivoice.log`. Ca eSpeak có tổng hợp WAV. Ca cài OmniVoice kiểm tra nạp worker.
- `target/s15all.log` ghi 235 kiểm thử Rust đạt, 0 lỗi. Đã lọc chương trình trợ giúp và ca tải mạng được chạy riêng. Hai ca tổng hợp OmniVoice trên môi trường CPU và CUDA có sẵn tạo 59.520 khung âm thanh mỗi ca, độc lập với kiểm thử cài mới.
- `target/s15focus.log` ghi 4 ca cục bộ đạt. `target/s15build.log` ghi bản release Windows x64 và Clippy nghiêm ngặt đạt. `target/s15pkgtests.log` ghi 50 kiểm tra đóng gói và 64 kiểm tra cập nhật đạt. `target/s15pack.log` ghi 5 lần mở portable và 14 tệp mẫu giữ nguyên. Kiểm tra độc lập 699 mục ZIP, chỉ Studio và manifest thay đổi so với 14a.
- Đã mở đúng Setup EXE, kiểm tra hai lựa chọn ngôn ngữ trống, nút tiếp tục bị khóa và hủy trước trang chào. Chưa chạy trọn vòng đời bộ cài trên Windows sạch. Chưa chạy lại ba bộ đọc còn lại trong Inno. Gói nội bộ chưa ký, giữ cùng số phiên bản 0.1.0-alpha.1.

## Bộ cài Windows · m6-internal-14a

Bản 14a thêm lựa chọn ngôn ngữ bắt buộc vào giao diện Inno Setup của bản 14. Studio và MCP giữ nguyên từ 13c. ZIP trùng từng byte với 13c, gồm 699 mục. Số phiên bản vẫn là 0.1.0-alpha.1. Đối chiếu tệp trong `target/packaging/m6-internal-14a/` theo bảng sau.

| Tệp | Byte | SHA-256 |
|---|---:|---|
| Setup EXE | 18.419.160 | `3dacffdc7e9d8da8e4fe28dfb6635900b65055045e13dab02c9639fb547a6f92` |
| Portable ZIP | 83.355.045 | `547a83302181bbc66ea585e5f935d4358a390ca5d5a3dc38d55382018f70ae23` |

- Mở trực tiếp EXE 14a, kiểm tra cả hai ô ngôn ngữ chưa chọn và nút tiếp tục bị khóa, sau đó bấm Hủy trước màn hình chào. Ảnh cửa sổ thật ở `target/setup14/language-14a.png`. Bản thử giao diện đã chạy cả hai hướng với tham số ngôn ngữ Inno đặt ngược lựa chọn trong hộp thoại. Đã kiểm tra ngôn ngữ các bước chính và tham số TTS tương ứng. Cài im lặng bỏ qua hộp thoại.
- Đã chạy cửa sổ Inno VI và EN với bản thử chỉ có giao diện, đích tạm, không ghi registry, tạo lối tắt, tải model hay chạy Studio. Đã thử đi tới và quay lại, bật rồi bỏ lối tắt, chọn và bỏ model cuối cùng, chọn nhiều model, kiểm tra giá trị trên trang xác nhận và đến trang hoàn tất. Phần trợ giúp dung lượng mở được bằng Enter và Space, đóng bằng Escape. Ảnh tại `target/setup14/`.
- `target/s14atests.log` ghi 50 kiểm tra đóng gói và 64 kiểm tra cập nhật đạt. `target/s14apack.log` ghi kết quả kiểm tra manifest, SHA-256, khóa bảo trì, hai cửa sổ chọn model và năm lần mở portable. Cả 14 tệp mẫu giữ nguyên.
- Bộ cài chưa ký. Chưa chạy trọn quy trình cài mới, nâng cấp, sửa và gỡ trên máy Windows sạch. Chưa kiểm tra nhiều mức DPI. Một số thông báo hệ thống và trình gỡ cài đặt có thể dùng ngôn ngữ của Windows hoặc Inno. Các kiểm thử Rust và TTS ở phần 13c áp dụng cho cùng tệp thực thi.

## Kiểm tra phiên bản và khôi phục · m6-internal-13c

Các bản 13, 13b và 13c cùng có số phiên bản 0.1.0-alpha.1. Dùng gói 13c trong thư mục `m6-internal-13c` và đối chiếu SHA-256 trong bảng bên dưới. Bản 13 có thể chọn sai phiên bản khi junction mất đích. Bản 13b đã chặn junction nhưng vẫn có thể chấp nhận bản sao thiếu catalog, hoặc chọn sai database khi các cờ trong catalog bị hỏng.

- `target/s13call.log` ghi 234 kiểm thử Rust đạt, gồm 40 ca ứng dụng. Lọc hai điểm vào `process_child_helper` và `online_tts_install`. Không tải thêm model trong lần chạy này. Đã kiểm tra định dạng Rust, build release chuẩn và Clippy toàn workspace với cảnh báo là lỗi (`target/s13cbuild.log`). Slint Viewer kiểm tra Studio và trình chọn TTS, chỉ báo thông tin dự án chưa chọn edition 1.19.
- OmniVoice tạo giọng, tạo tệp nghe thử và tổng hợp 59.520 khung cho mỗi lần thử CPU và CUDA. Đã kiểm tra quy trình xuất M4B ghép 12,39 giây, MP3 mới 12,81 giây và M4B tiếng Việt 13,65 giây. Máy chủ giả và VieNeu thật tạo M4B dài 7,09 giây. Không gửi AI trả phí. Chưa nghe duyệt chất lượng.
- Ảnh ở `target/s13c-final/`. Đã so khớp từng điểm ảnh của bốn màn hình chỉnh lời thoại VI/EN, người kể và gộp nhân vật với bản 13b. Hai ảnh chọn model dùng dữ liệu trạng thái giả trong Slint Viewer.
- Đã tái hiện cả hai trường hợp trên dữ liệu giả trong `target/s13cbefore.log`. Trước đây, Reader chỉ cộng các cờ nên dãy 1, 1, −1 trông giống như có một bản đang dùng. Nay Reader kiểm tra từng giá trị, số phiên bản dương và không trùng, đúng một phiên bản đang dùng và một bản chính. Hai vai trò có thể thuộc cùng một bản. Không yêu cầu số liên tiếp vì Python có thể ẩn bản 1.
- Trình sao lưu, kiểm tra và phục hồi yêu cầu catalog khi có thư mục quản lý phiên bản. Dự án cũ không có thư mục này vẫn sao lưu được. Kiểm tra 17 ca đọc và khôi phục ban đầu đạt trong `target/s13cfocus.log`.
- Đối chiếu 30 tệp prompt, schema, ngôn ngữ, phân đoạn, Unicode và mã băm với Python 3.12.10 bằng [chế độ kiểm tra](crates/script/README.md) trong thư mục tạm. Bản gốc khớp toàn bộ (`target/s13cfixtures.log`). Trên bản sao, đã phát hiện đủ một tệp thiếu, một tệp thừa và một chỉ dẫn bị đổi byte, không ghi đè dữ liệu kiểm tra.
- Một bản sao giả đã bỏ catalog khỏi cả dữ liệu lẫn manifest, nên mọi mã băm còn lại vẫn đúng. Xác minh, khôi phục nguyên trạng và khôi phục kèm nâng cấp đều phát hiện lỗi. Cả hai lần khôi phục đều không tạo thư mục đích và giữ nguyên bản sao. Đã thử thêm số bản trùng ở checkpoint Python, cờ sai ở dự án và tập, cùng dãy số không liên tiếp hợp lệ.
- Đã chạy riêng 8 ca sửa và mở lại sách (`target/s13crules.log`). Trên dự án tạm do Python tạo, quy tắc xưng hô theo cảnh của Nora với Keeper chặn thao tác gộp. Python xác nhận đúng chiều, giữ cặp “cháu” và “bác”, lời thoại, khóa giọng và mốc nghỉ. Sau khi xóa quy tắc trên mẫu thử bằng Python, Rust gộp thành công. Studio chưa có trình sửa quy tắc xưng hô. Bộ tham chiếu bổ sung gồm 35 ca Python cho danh bạ, quy tắc và đề xuất xưng hô đã đạt trong `target/s13caddress.log`. Đề xuất dùng phản hồi giả.
- `target/s13cpy.log` ghi 6 kiểm thử Python cho công cụ đối chiếu và kiểm kê wheel. Ruff đạt. Hai tệp OFL của phông chữ giữ nguyên byte so với WebApp.
- `target/s13ctests.log` ghi 44 kiểm tra đóng gói và 64 kiểm tra cập nhật trên dữ liệu thử. Gói thật trong `target/packaging/m6-internal-13c/` được xác minh riêng (`target/s13cpack.log`). ZIP có 699 mục. Studio và MCP khớp từng byte với bản release. Đã kiểm tra hai cửa sổ chọn TTS VI/EN và khóa bảo trì. Đối chiếu trực tiếp EXE cho thấy cả 3 phông, 4 tệp mã worker, 5 tệp khóa TTS, văn bản và audio mẫu VI/EN trùng byte với nguồn. Gói không kèm trình thông dịch Python, wheel, model, FFmpeg, sách bên ngoài hay metadata Cargo riêng. Còn 48/413 gói Cargo cần rà soát.
- Khi biên dịch bộ kiểm thử, đã mở Studio từ ZIP 5 lần. Windows cấp handle sau 118,90 ms ở lần đầu và 62,80–84,36 ms ở bốn lần sau. Working set 34,13–34,20 MiB. Không thấy tiến trình con hay cổng TCP lắng nghe tại các thời điểm lấy mẫu. Cả 14 tệp mẫu giữ nguyên. Chưa thử vòng đời bộ cài trên máy sạch.

### Hiệu năng Reader 13c

Sau khi build, Clippy và các kiểm thử kết thúc, đã đo Lighthouse bằng tệp kiểm thử release với 32 đơn vị sinh mã cho crate ứng dụng. Không xóa cache hệ điều hành. Mỗi lượt chờ cả trạng thái âm thanh và ảnh chụp khung hình, chuyển chương 40 lần. Đo cuộn riêng trên 4.000 đoạn song ngữ. Số liệu gốc nằm trong `target/s13cmeasure.log`.

| Phạm vi | Lượt | P95 chuyển chương mỗi lượt (ms) | Chậm nhất (ms) | Trung vị FPS dựng phần mềm |
|---|---:|---|---:|---:|
| Bình thường | 5 | 50,19 / 45,05 / 29,41 / 37,00 / 30,22 | 62,89 | 184 |
| Một CPU logic | 3 | 41,24 / 47,71 / 52,09 | 158,57 | 154 |
| Cùng CPU với luồng cạnh tranh | 3 | 77,44 / 65,26 / 53,15 | 359,55 | 152 |

Ở năm lượt bình thường, khung đầu mất 105,31–157,79 ms, audio đầu 90,70–141,43 ms. Trung vị chuyển chương 22,41–37,02 ms. Có 1.834 sự kiện cuộn trong 10,004 giây. Khi giới hạn CPU, luồng cạnh tranh chiếm 26,4% thời gian một CPU. P95 đạt mục tiêu dưới 100 ms trong cả 11 lượt nhưng vẫn có lần chuyển chậm. Lượt đo trước trong lúc biên dịch có hai lần P95 vượt 100 ms, xem phần 13b. Chưa nghiệm thu tải kéo dài hay đo khung hình hiển thị vật lý.

| Tệp 13c | Byte | SHA-256 |
|---|---:|---|
| Studio EXE | 75.767.534 | `93ef7367b74fa9e974754676f6b97faae92cbdf54db30cd5dcb87c344ae1cf99` |
| Portable ZIP | 83.355.045 | `547a83302181bbc66ea585e5f935d4358a390ca5d5a3dc38d55382018f70ae23` |
| Setup EXE | 17.887.357 | `da99a0fe00006fa2f3eba0240494f8605c7fe445a5410b5c04f4db8a44696a52` |
| reader-mcp.exe | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |

## Chỉnh từng đoạn, gộp nhân vật và kiểm tra TTS · m6-internal-13b

Bản thử Windows x64, chưa ký. Thư mục `target/packaging/m6-internal-13b/` giữ riêng bộ cài và ZIP. Bản 13 trung gian có thể chọn nhầm bản 1 khi thư mục quản lý phiên bản là junction mất đích. Bản 13b được giữ làm mốc đối chiếu. Dùng 13c cho thử nghiệm mới. Mở [hướng dẫn sử dụng](README.md#vai-đọc-và-khoảng-nghỉ) để xem phạm vi thao tác.

- Khi mục `.project-runs` tồn tại, cần catalog hợp lệ. Từ chối junction tại thư mục quản lý phiên bản, kể cả khi mất đích. Đã tái hiện trường hợp chọn nhầm phiên bản với `try_exists()` và chuyển sang kiểm tra chính mục liên kết bằng `symlink_metadata()`. Kiểm tra thêm trường hợp thay thư mục sao lưu bằng junction và thay thư mục phiên bản sau khi đã mở bộ ghi.
- Reader phát riêng nhóm cue liên tiếp của một đoạn có chỉ mục và dừng ở cuối nhóm. Mốc thời gian vẫn cho phép nghe tiếp. Chưa hỗ trợ định vị đoạn trong tệp ghép nhiều chương thiếu chỉ mục tương ứng.
- Chỉnh người nói, người nghe, cảm xúc, POV và khoảng nghỉ cuối đoạn. Chỉ ghi vào dự án phân tích Native v12, phiên bản dự án 1 trong Books riêng. Giữ lời dịch tay, đánh dấu bản dịch máy liên quan cần duyệt khi đổi người nói hoặc nghe. Khoảng nghỉ tính theo ký tự Unicode và theo bản đọc. Đã thử cả mốc nguyên tác neo vào đơn vị trước đó. Khi áp dụng người kể cho cả chương, bỏ qua đoạn đã chốt và từ chối ghi đè POV có kết quả quét Python hoàn tất.
- Chỉ gộp hai hồ sơ sau xác nhận. Giữ ID đích, lưu ánh xạ ID cũ, chuyển bí danh và tham chiếu, giữ khóa giọng phù hợp. Khi có xung đột giọng, quy tắc xưng hô liên quan hoặc dữ liệu quét và phân tích Python phụ thuộc, Studio từ chối gộp. Có sao lưu SQLite trước thay đổi. Python đã tạo dự án giả rồi mở lại sau từng lần Rust sửa và gộp. Bài `python_reopens_passage_directions_and_merged_references` kiểm tra người nghe, tự thoại, ngôi kể, cảm xúc, lời dịch, hai kiểu địa chỉ khoảng nghỉ, khóa giọng và khóa ngoại.
- Thêm tập trên dự án Native với 12 đuôi tệp. Giữ tệp nguồn trong suốt quá trình đọc và xuất bản trên Windows. Xác minh trùng mã băm, thứ tự, ngôn ngữ và khôi phục giao dịch. Thử HTML qua mã ứng dụng, thử toàn bộ đuôi tệp ở lớp phiên bản. Khi thêm tập, PDF cần lớp chữ.
- Nhịp đọc theo dấu câu, đổi vai và đoạn văn đã đối chiếu Python. Ưu tiên cảm xúc do thẻ SML chỉ định, sau đó dùng mẫu OmniVoice phù hợp nếu có. Khóa MP3 xét cảm xúc lời thoại và khoảng nghỉ. Đổi tên đơn thuần giữ khóa vai.
- Quét tập dài theo ngân sách 96 KiB cho nội dung prompt, tính cả tiêu đề, danh bạ, chỉ dẫn và schema. Giữ biên nhận từng phần và chặn chia lại lượt cũ chưa rõ kết quả. Đã thử máy chủ giả với UTF-8, bằng chứng sai phần, POV xung đột, dừng, mở lại và gửi lại đúng một lần. Giới hạn theo byte chưa xác nhận giới hạn token của nhà cung cấp. Không gọi AI trả phí.
- Lịch sử Native tách lần thử, đã gửi, chưa gửi và chưa rõ. Mã HTTP, loại lỗi cố định và các mốc thời gian có thể thiếu. Mốc nhận header gồm kết nối và tải lên, chưa đo riêng thời gian kết nối. Nhật ký cũ mở ở chế độ chỉ đọc. Tổng token bao gồm cả các dòng ngoài giới hạn hiển thị 100 dòng.
- Kiểm tra môi trường CPU cục bộ không chạy Python hoặc tải tệp. Chỉ sửa các mục đã chọn. Kiểm tra kích thước nhanh có thể bỏ qua lỗi nội dung cùng kích thước, nên khi người dùng yêu cầu cài, chương trình kiểm tra sâu cả mục đã đánh dấu sẵn sàng. Lỗi sửa và trạng thái thử lại không bị xóa bởi kiểm tra nhanh. Xác minh eSpeak NG trong thư mục tạm, tạo WAV 33.029 khung và không tải lại khi gọi cài lần hai (`target/s13espeak.log`). Không tải lại bốn model khác trong đợt này.
- Kiểm kê ngoại tuyến 108 wheel qua `tools/audit_tts_wheels.py --binaries`. Có 597 mục nhị phân, 582 SHA-256 khác nhau trong 33 wheel. Chạy lại cho cùng báo cáo `45a3e5a473442397ca743e71eb60532fb067a3d60aca90a3eab3f29505908b82`. Đã kiểm tra [giấy phép ở ba kho nguồn và các DLL cần rà soát](packaging/LICENSE-REVIEW.md#source-checks-for-wheels-without-separate-notices). Chưa xác định quyền phân phối toàn bộ. Đã đối chiếu 47 tệp trong thư mục LICENSES với nguồn Cargo. Còn [48/413 gói cần xem xét](packaging/LICENSE-REVIEW.md#cargo-review-for-the-windows-gnu-build), gồm 15 gói dự án, 12 gói Slint và 21 thư viện thiếu văn bản giấy phép trong gói.
- `target/s13ball.log` ghi 229 ca Rust đạt, không có lỗi. Đã chạy cả hai ca junction Windows, kiểm tra catalog, đọc lại bằng Python, OCR, xuất audio và hai lần tạo giọng OmniVoice CPU/CUDA với 59.520 khung mỗi lần. Luồng máy chủ giả → VieNeu → M4B cho bản ghi 6,65 giây. Lọc điểm vào tiến trình phụ `process_child_helper` và ca tải model `online_tts_install`, đã chạy riêng ca tải với eSpeak NG. Build release chuẩn và Clippy toàn workspace với cảnh báo là lỗi đạt trong `target/s13bbuild.log`.
- Bộ tham chiếu M0 gồm 24 tệp Python. Lượt đầu trong `target/s13m0.log` có 556 ca đạt, một ca hủy ghép MP3 vượt ngưỡng 4 giây (4,75 giây) và hai ca bỏ qua. Ca chậm đạt khi chạy riêng (0,54 giây) và khi chạy lại toàn bộ, giữ nguyên ngưỡng. Lượt sau đạt 557 ca trong 194,39 giây, bỏ qua hai ca symlink do thiếu quyền Windows (`target/s13m0b.log`). Kiểm tra junction không thay thế hai ca này.
- `target/s13bnotices.log` ghi 44 kiểm tra đóng gói và 64 kiểm tra cập nhật đạt. `target/s13bpack.log` xác nhận manifest, SHA-256, khóa bảo trì, hai cửa sổ chọn TTS VI/EN và 5 lượt khởi động. Windows cấp handle cửa sổ sau 133,85 ms ở lượt đầu và 28,56–76,30 ms trong 4 lượt sau. Working set 34,09–34,15 MiB, không thấy tiến trình con hoặc cổng TCP lắng nghe khi lấy mẫu. Giữ nguyên 14 tệp mẫu. ZIP có 699 mục. Cả hai EXE trong ZIP trùng từng byte với bản release. Chưa chạy bộ cài đầy đủ trên máy sạch.

- Đo với Lighthouse và 40 lần chuyển chương mỗi lượt. Trong lúc biên dịch, `target/s13stress.log` ghi P95 trên một CPU logic là 87,03 / 56,03 / 61,78 ms. Thêm luồng cạnh tranh trên cùng CPU cho 115,06 / 164,98 / 62,60 ms, cực đại 820,46 ms. Trung vị tốc độ dựng khi cuộn tương ứng 135 và 130 FPS, luồng cạnh tranh chiếm 20,3% thời gian một CPU.
- Sau khi biên dịch xong, `target/s13bmeasure.log` ghi 5 lượt thông thường, khung đầu 136,18–180,22 ms, audio đầu 122,21–158,78 ms, trung vị chuyển chương 22,60–34,12 ms, P95 29,54–50,73 ms. Cuộn 4.000 đoạn song ngữ trong 10,001 giây, 1.830 sự kiện, trung vị 185 FPS dựng phần mềm. Giới hạn một CPU logic, P95 là 39,96 / 36,72 / 46,65 ms, riêng một lần chuyển chương mất 366,25 ms. Thêm luồng cạnh tranh (28,9%) cho 50,58 / 53,05 / 72,54 ms. Cuộn tương ứng 176,5 và 138 FPS. Chưa đo hiển thị vật lý hay chứng minh độ trễ ổn định trong tải kéo dài.

| Tệp | Byte | SHA-256 |
|---|---:|---|
| Studio EXE | 75.752.995 | `3f919df75dbcd8b922f58412a47351fced00340840d16a4304cbb82a8efcc0da` |
| Portable ZIP | 83.340.435 | `f74cdb76ad08664dcba8e9726fc5726851405f7259975ef69baa568d081b25e7` |
| Setup EXE | 17.885.542 | `9dfc0e5b12e59400bd14b55ecbfa9b2bb48689f0b9429a322bb03e9f16c14142` |

## Hồ sơ nhân vật · m6-internal-12

- Danh sách theo phiên bản sách, số đoạn từ các chương đang chọn. Dùng chung ô chọn Sakuga và tooltip VI/EN. Tên, bí danh, giới tính, đặc điểm chỉnh được ở run 1 của sách Native v12 có dấu `analysis-v1`, mã sản xuất và định danh sách phù hợp trong `Books`. Dự án WebApp và Lighthouse chỉ đọc hồ sơ. Không gọi AI khi sửa.
- Đối chiếu tên và bí danh khác chủ bằng khóa NFC và casefold. Không gộp nhân vật tự động. Khóa dự án, kiểm tra bản đang mở và danh sách trước khi ghi, tạo bản sao SQLite trước thay đổi và kiểm tra toàn vẹn trong giao dịch. Giữ ID, tham chiếu người nghe và POV, bản dịch tay, tệp phân vai, khóa tra MP3 và nhật ký token. Tên hiển thị đổi làm hết hiệu lực mã phân trang MCP cũ. Khóa phân vai ban đầu nằm trong `settings` với tên `native_cast_role:<id>`. Bản sách mới chỉ chứa nguồn loại bỏ khóa này.
- `target/dir12all.log` ghi 190 ca Rust đạt, 0 lỗi, trong đó có 32 ca ứng dụng. Lọc hai điểm vào `process_child_helper` và `online_tts_install`. Có kiểm tra đổi tên hai lần, giữ vai đã khóa trên đĩa, tên trùng Unicode, xung đột từ bản danh bạ cũ, sao lưu thất bại, thay đổi dấu nhận diện và phân trang MCP. Đã kiểm chứng tiếp tục AI bị ngắt với máy chủ giả, sửa hồ sơ sau khi xuất bản và đối chiếu POV bằng ID lưu trong SQLite. Không gửi API trả phí. Đã chạy OCR, 20 tổ hợp audio, VieNeu CUDA, OmniVoice và luồng API giả đến M4B qua VieNeu thật. Các mẫu v8 và v11 mở danh bạ chỉ đọc, không đổi byte hoặc thêm tệp. 30 kiểm thử Python danh bạ và đọc snapshot đạt trong `target/dir12py.log`.
- Ảnh từ kiểm thử Slint nằm ở `target/dir12-final/characters-vi.png` (640 × 420) và `characters-en.png` (1.060 × 680). Đã kiểm tra cả hai cửa sổ bằng Slint Viewer. Trong lúc biên dịch, `target/dir12measure.log` đo 1.825 sự kiện cuộn trong 10,002 giây với 4.000 đoạn, 184–185 FPS dựng phần mềm, trung vị 185 ở tám khoảng một giây giữa. `target/dir12reader.log` ghi 5 lượt Lighthouse có kiểm tra audio. Từ khi khởi tạo giao diện thử đến khung hình đọc đầu tiên mất 71,72–87,23 ms. Mỗi lượt chuyển 40 chương, trung vị 19,07–22,90 ms, P95 21,81–30,16 ms. Bản thử dùng 32 đơn vị sinh mã cho crate ứng dụng. Chưa đo FPS hiển thị vật lý hay tải máy có kiểm soát.

- Chạy riêng ca bổ sung `python_registry_reads_native_profile_with_original_locked_voice` sau khi khởi động lượt workspace. Python tạo dự án giả trong thư mục tạm, Rust sửa hồ sơ, Python mở lại và kiểm tra ID, tên mới, bí danh đã thêm hoặc bỏ, chữ Unicode tương đương, giọng đã khóa, toàn vẹn và khóa ngoại. Kết quả đạt trong `target/dir12cross.log`. Định dạng, Clippy toàn workspace với cảnh báo là lỗi và Ruff đạt.
- `target/dir12pkgtests.log` ghi 39 kiểm tra đóng gói và 64 kiểm tra cập nhật đạt. `target/dir12pack.log` xác nhận khóa bảo trì, chọn TTS VI/EN, SHA-256 và 5 lượt mở gói giải nén. Windows cấp handle cửa sổ sau 23,48–74,85 ms, working set 32,70–32,76 MiB, không thấy tiến trình con hoặc cổng TCP lắng nghe khi lấy mẫu. Giữ nguyên 14 tệp mẫu. EXE release chuẩn trùng từng byte với EXE trong ZIP. Bản chưa ký, còn 52/413 gói Cargo cần rà soát và chưa nghiệm thu vòng đời cài đặt trên máy sạch.

| Tệp Windows x64 nội bộ | Byte | SHA-256 |
|---|---:|---|
| `story-audiobook-native.exe` | 72.329.707 | `6a4ce56d357ba0500428325c342c984ef31c53838d6ca1f475bc5e394393fc98` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 79.236.313 | `87e4b46cc19d29b565c834a4f18a6b049632a97feb66cb1d767bfa249c5f97c3` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 17.533.979 | `fe7a168cf067888f88568e2f1d86379a608ae60551ed5fac43f16bc7d0ec3664` |

## Chọn giọng trong Reader · m6-internal-11

- Ô chọn Slint dùng chung cho Reader, Nhập sách, Sản xuất, Phân tích và Cài đặt. Danh sách từ 9 mục hỗ trợ tìm kiếm Unicode NFC. Khi lọc, chỉ số vẫn trỏ vào dữ liệu ban đầu kể cả khi tên trùng. Điều hướng và Esc giữ nguyên giá trị đã xác nhận. Nhãn trợ năng và viền tiêu điểm được cập nhật cho ô nhập. Phần soạn thảo và nhập liệu IME dùng cơ chế Slint.
- Chọn giọng riêng theo vai từ cột phải khi đọc theo đoạn. Bản nháp dùng chung với Sản xuất. Khi bấm **Lấy giọng** tại Reader, chỉ mở bản đã lưu nếu bản nháp trống và chưa nạp. **Mặc định** bỏ riêng một vai. Đối chiếu bản đã mở dưới khóa ghi trước khi lưu, từ chối thay đổi từ cửa sổ khác và phân vai đã khóa. Tệp JSON tuần tự hóa phải nhỏ hơn 1 MiB. Dữ liệu nằm trong kho Native. Khi đổi sách, bản đọc hoặc bộ đọc, bản nháp chưa lưu sẽ bị xóa.
- `target/sk11scroll.log` ghi 1.643 sự kiện cuộn trong 10,004 giây ở 1.360 × 790 px logic, 4.000 đoạn song ngữ tự tạo. Bộ đếm Slint `refresh_lazy,console` trên Winit và bộ dựng phần mềm đo 158–175 khung hình/giây, trung vị 163 trong tám khoảng một giây ở giữa. Ảnh đầu và cuối khác nhau. Đây là tốc độ dựng, chưa xác minh tốc độ màn hình hiển thị, độ trễ từng khung hoặc mức tải các ứng dụng khác. Bản kiểm thử dùng 32 đơn vị sinh mã cho crate ứng dụng để tách khỏi lượt kiểm thử trước. Bản đóng gói dùng cấu hình release chuẩn.
- Lượt cuối `target/sk11final.log` đạt 189 ca Rust, 0 lỗi, gồm 31 ca ứng dụng. Đã thử hành trình Reader, phiên bản, chỉnh sửa, tooltip, lưu phân vai từ Reader rồi mở lại ở Sản xuất, OCR, 20 tổ hợp định dạng và số kênh, VieNeu CUDA, OmniVoice, M4B, đối chiếu checkpoint Python và API giả. Lọc hai điểm vào `process_child_helper` và `online_tts_install`. Không tải lại model trong lượt này. Lượt trước khi thu gọn cột giọng cũng đạt 189 ca. Không cộng hai lượt. Định dạng, Clippy toàn workspace với cảnh báo là lỗi, Slint Viewer, Ruff đạt. Ảnh thử trong `target/sk11-final/` gồm `speaker-menu.png`, `speaker-short.png` và `select-filter.png`. Hai dòng tiếng Việt trùng tên là dữ liệu thử ánh xạ chỉ số.
- Mã worker và hai giới hạn 1,2 giây, 5 giây giữ nguyên. Cả hai ca từng lỗi ở bản 10 đã đạt khi chạy riêng trong `target/sk11worker.log` và trong lượt workspace `target/sk11all.log`. Thời gian khởi động Python vẫn phụ thuộc tải máy.
- Công cụ `tools/audit_tts_wheels.py` kiểm tra 108 wheel khác nhau của 103 cặp tên và phiên bản, tổng cộng 511.288.534 byte cho mọi lựa chọn của 5 lockfile CPU. Thu được 192 tệp thông báo, 165 nội dung khác nhau. SHA-256 của `inventory.json` là `88c49c454f63b7a179721b696c12f2ce184b37040c2d82e9f8526bc59862ad18`. Chạy lại ngoại tuyến cho cùng kết quả. Ba bài kiểm tra công cụ đạt. Xem [các gói còn thiếu thông báo và phạm vi rà soát](packaging/LICENSE-REVIEW.md#optional-cpu-wheel-downloads). Không kèm wheel hay bộ nhớ đệm trong EXE hoặc ZIP.
- `target/sk11pkgtests.log` ghi 39 kiểm tra đóng gói và 64 kiểm tra cập nhật portable đạt. `target/sk11pack.log` xác nhận khóa bảo trì, cửa sổ chọn TTS VI/EN, SHA-256, 5 lần mở bản giải nén và 14 tệp mẫu giữ nguyên. Thời gian đến khi Windows cấp handle cửa sổ 51,38–132,46 ms, working set 32,25–32,32 MiB, không thấy tiến trình con hoặc cổng TCP lắng nghe khi lấy mẫu. EXE chưa ký, chưa thử vòng đời cài đặt trên máy sạch. Còn 52/413 mục Cargo cần rà soát.

| Tệp Windows x64 nội bộ | Byte | SHA-256 |
|---|---:|---|
| `story-audiobook-native.exe` | 71.067.423 | `b6c317202ca86e8966b4a5eb7f468d71c294ec23c395eceeae6a2c700e229fc4` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 77.973.457 | `4f204058daed68230801452f8d134ba13211c708a38c1028b11022031e7dc9bd` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 17.402.779 | `272523d4e198706880b57784929939a4f41fddfb6003e76aa3d4685d1399c090` |

## Giao diện Sakuga · m6-internal-10

- Đối chiếu ảnh [Studio Web](../docs/images/studio-reading-en.webp), mã trong `frontend/src/shared/sakuga/` và bảng màu của WebApp. Lớp Slint dùng Nunito 400/700, IBM Plex Mono 400, nét mực, bóng tím, hiệu ứng nén và nảy, tia, khói, vệt chém và chữ ドン. Cả hai cửa sổ đọc cài đặt chuyển động khi mở. Mỗi cửa sổ chỉ vẽ một hiệu ứng va chạm tại một thời điểm.
- Reader có lối tắt thao tác, danh sách người nói theo chương và dạng sóng kéo được. Dấu chọn chương và đoạn đang nghe lấy từ dữ liệu thật. Thanh thao tác không giả lập kết quả phân tích hay trạng thái thanh toán. Nút phân tích mở trang chọn nguồn và xin phép riêng. Cửa sổ chọn tệp, danh sách thả xuống và chức năng soạn thảo dùng cơ chế gốc của Slint hoặc Windows.
- `target/sk10run.log` ghi 23 ca ứng dụng đạt, 6 ca mặc định bỏ qua. Chạy riêng hành trình Reader với audio tắt tiếng, chỉnh sửa, đổi phiên bản và tooltip OCR đạt trong 7,47 giây (`target/skjourney.log`). Đã chạy thử AI bằng máy chủ giả rồi dùng VieNeu thật tạo M4B. Chưa chạy lại bốn ca tích hợp audio riêng và ca tải model trực tuyến trong bản này.
- Kiểm tra 8 khung hình mỗi chuỗi bằng đồng hồ mô phỏng của Slint, gồm nút chính, công tắc hai chiều, ô chọn và giảm chuyển động. Ca kéo dạng sóng từ 25% tới 75% chỉ phát một lệnh tua khi thả. Đã thử phím End, kích hoạt trợ năng trên ô chọn model, lưu tùy chọn và mô phỏng cờ giảm chuyển động. Chưa đo FPS hoặc kiểm tra bằng trình đọc màn hình thật. Ảnh trong `target/sk-shots/`. GIF minh họa ghép các khung hình ở 10 fps, thời gian khác lúc sử dụng.
- Chạy lại hai ca worker giả với mã gốc sau build (`target/skworker-idle.log`). Hủy cây tiến trình đạt, dù ca này từng vượt 5 giây khi có tải. Ca `fake_worker_timeout_terminates_worker` vẫn quá 1,2 giây trong lúc nạp worker, trước thao tác cần thử. Chạy riêng Python với cùng nhóm import mất 1,78 giây. Giữ nguyên giới hạn, mã worker và bài thử. Chưa có lượt xanh toàn workspace cho bản này.
- `target/sk10pack.log` ghi 5 lần mở ZIP đã giải nén, 124,83–686,13 ms đến khi có cửa sổ, 32,19–32,25 MiB. Không thấy tiến trình con hoặc cổng TCP lắng nghe lúc lấy mẫu. 14 tệp mẫu giữ nguyên. Kiểm tra khóa bảo trì, cửa sổ chọn model VI/EN và cả hai SHA-256 đều đạt.
- Đối chiếu trực tiếp từng tệp TTF với dữ liệu nhúng trong EXE. Hai giấy phép OFL có trong gói. Kiểm tra 39 mục đóng gói, 64 mục cập nhật portable trong `skpkgtests.log`. Còn 52/413 gói Cargo cần rà soát giấy phép.

| Tệp trong bản Windows x64 chưa ký | Byte | SHA-256 |
|---|---:|---|
| `story-audiobook-native.exe` | 65.816.315 | `7184741aaaa31c061be11891d5a8703c03e04217ac2781f54b3e4ce2aa31ec91` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 72.720.198 | `2b9906cf334df121b80705c6bc827268e047a32f876db5fb167d51c59fc84b88` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 17.087.326 | `f31538b783dafac0771a4343e291d209cfd313fc5b048139a618198b3c6fccd9` |

## Giao diện và nhập sách · m6-internal-09

- Theo [quy tắc nội dung giao diện](../DESIGN.md#interface-copy-and-tooltips), phần giải thích dùng tooltip ở biểu tượng ⓘ. Hỗ trợ rê chuột, bấm, Tab rồi Enter hoặc Space, Esc để đóng. Giữ nhãn, dữ liệu, trạng thái, lỗi, phạm vi đồng ý gửi API, phí và thông báo giấy phép. Bản hướng dẫn đầy đủ nằm trong tệp INTERNAL-PREVIEW.txt đi kèm, không còn là một trang của bộ cài.
- Kiểm tra hai ngôn ngữ bằng Slint Viewer 1.19.1, gồm cửa sổ cài model rộng 490 px và màn hình nhập rộng 640 px. Kiểm tra bàn phím trên backend thử nghiệm của Slint. Chưa kiểm tra với trình đọc màn hình Windows thật.
- Chọn thư mục một cấp hoặc chọn nhiều tệp. ZIP tài liệu, ZIP ảnh và CBZ được nhập thành một sách theo thứ tự số, có giới hạn số mục và kích thước. Các ca thử kiểm tra quyền truy cập đường dẫn, CRC, tên trùng, tệp lồng, trộn chữ và ảnh, lưu nguyên bản và không giải nén ra ngoài.
- OCR Windows đọc PDF khi bật riêng. Mẫu PDF hai trang có ảnh JPEG được kiểm tra cả nhánh tắt OCR, hủy ở trang hai và đọc đủ hai trang trước khi lưu. CBZ hai ảnh được kiểm tra riêng. Máy thử có gói en-US và de-DE. Chưa đánh giá bản quét tiếng Việt, nhận dạng cột, thứ tự khung truyện hoặc bản in kém chất lượng.
- RTF đọc phần chữ hiển thị, có ca thử Unicode và dữ liệu nhúng. MOBI 6 nhận văn bản thô hoặc nén PalmDOC không mã hóa. Mẫu .azw là dữ liệu tổng hợp có cấu trúc MOBI 6. Chưa xác nhận sách AZW mua từ cửa hàng. Chưa hỗ trợ DRM, KF8, HUFF/CDIC và DOC nhị phân. [Giới hạn nhập](README.md#tạo-audio-trực-tiếp-và-xử-lý-nhiều-sách).
- Mẫu MOBI của Project Gutenberg có phần đầu và đúng 12 chương. Kiểm tra OCR cùng tooltip bằng chuột, bàn phím và kích hoạt qua trợ năng đã đạt. `target/all9b.log` ghi 183 đạt và 2 lỗi thời gian ở worker giả. Lần chạy lại riêng đã đạt nhánh hủy nhưng khởi động Python còn vượt 1,2 giây. `target/py9b.log` ghi 89 kiểm thử Python TTS đạt khi chạy lại, giữ nguyên thời hạn.
- 37 kiểm tra đóng gói và 64 kiểm tra cập nhật portable đạt trong `target/tip-packtests.log`. Fixture Inno kiểm tra chọn model và chế độ im lặng, không cài ứng dụng lên máy chính. Chưa kiểm tra toàn bộ vòng đời cài đặt trên Windows sạch.

Bản dựng Windows x64 tại `target/packaging/m6-internal-09/`, phiên bản 0.1.0-alpha.1, chưa ký. Xem `target/pkg9.log`. Cả hai tệp SHA-256 và nội dung ZIP đều khớp. Năm lượt mở portable ghi nhận 41,24–145,85 ms đến khi có cửa sổ, bộ nhớ 31,94–44,16 MiB. Không thấy tiến trình con hoặc cổng TCP lắng nghe khi lấy mẫu. 14 tệp thử giữ nguyên. Khóa bảo trì và hai cửa sổ chọn model VI/EN đều đạt. Còn 52/413 gói Cargo cần rà soát giấy phép.

| Tệp | Byte | SHA-256 |
|---|---:|---|
| `story-audiobook-native.exe` | 60.926.470 | `7d63fe99ed4ab8c1b53209b80c1019b16669cc561e399a12cdc83800f7da8343` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 67.819.614 | `886bb58e7b828f987e65230658d55ee13157c7d4fc86d67a9cdf0e50bf868301` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 16.564.218 | `e62fa41c64cb6222523b1bd7c946d63b4bcf06e7965f30e7e711788c3456b1ce` |

## Đối chiếu ebook2audiobook · m6-internal-08

Tham khảo [README tại dcf8af1](https://github.com/DrewThomasson/ebook2audiobook/blob/dcf8af18ab59c2f688f89a58822f75a577cabebe/README.md#features). Bảng này so sánh tính năng công bố với phạm vi đã triển khai trong Studio Native. Chưa chạy ứng dụng tham chiếu để so sánh chất lượng giọng hoặc hiệu năng. [Hướng dẫn sử dụng](README.md#tạo-audio-trực-tiếp-và-xử-lý-nhiều-sách) có ví dụ thẻ và giới hạn.

| Tính năng | Studio Native | Giới hạn |
|---|---|---|
| Nhiều sách và ô nhập chữ | Chọn nhiều tệp, nhập từng dự án riêng hoặc tạo một bản audio cho mỗi tệp. Dán văn bản tối đa 1 MiB. Tạm dừng, hủy và giữ lại các tệp chưa hoàn tất. | Chọn nhiều tệp thay cho quét cả thư mục. Trạng thái hàng đợi lưu trong phiên. Tạo trực tiếp dùng CPU và ngôn ngữ gốc. |
| Tài liệu | Thêm DOCX, ODT, FB2, HTML, HTM, XHTML bên cạnh EPUB, PDF có chữ và TXT. Có thể nhập để đọc, sản xuất hoặc chọn riêng trên trang AI. | Chỉ trích văn bản chính, tiêu đề hỗ trợ. Chưa có MOBI, AZW, AZW3, DOC, RTF, LRF, RB, SNB, TCR và ZIP tổng quát. Thêm tập trong giao diện vẫn dùng TXT. |
| OCR trên máy | Windows OCR nhận PNG, JPG, JPEG, BMP, TIF, TIFF. Đọc lại chữ tiếng Anh từ bốn loại ảnh tổng hợp và kiểm tra từng bản sao nguồn. | Cần gói ngôn ngữ phù hợp. Máy thử có en-US và de-DE. Chưa thử ảnh tiếng Việt và ảnh nhiều trang. PDF quét và gửi ảnh tới AI chưa được hỗ trợ. |
| Xuất | MP3, M4B, WAV, FLAC, M4A, OGG, AAC, MP4, MOV, WebM. Đã kiểm tra 20 tổ hợp mono và stereo, mốc chương và ảnh bìa theo khả năng của từng định dạng. | Hai kênh cùng lời đọc. FFmpeg và FFprobe cài riêng. MP3 còn là định dạng chỉ mục phát trong Reader. |
| SML | Khoảng nghỉ ngắn, dài và tùy chỉnh, đổi giọng theo ID, chọn mẫu cảm xúc OmniVoice. Thử eSpeak thực, tăng khoảng nghỉ từ 1,25 lên 2,5 giây và đo chênh lệch thời lượng FLAC trong sai số 1 ms. | Dùng 450 ms và 1.300 ms cố định để tái tạo bản đọc. Không dùng đường dẫn giọng trong sách. Không pha trộn nhiều cảm xúc. Ca kiểm tra cú pháp cảm xúc chưa xác nhận chất lượng mẫu bằng nghe thử. |
| Bộ đọc và ngôn ngữ | Giữ năm bộ đọc sẵn có, tạo giọng từ WAV được phép sử dụng hoặc mô tả bằng OmniVoice, gán giọng theo nhân vật và 14 mã ngôn ngữ. | Không nhập trọng số tùy ý hay cài toàn bộ bộ đọc và preset của dự án tham chiếu. Số ngôn ngữ thực tế tùy từng bộ đọc. |

Bản dựng Windows x64 tại `target/packaging/m6-internal-08/` giữ phiên bản 0.1.0-alpha.1 và bước chọn model của bản 07. Chỉ dùng nội bộ. Hai tệp đều chưa ký.

| Tệp | Byte | SHA-256 |
|---|---:|---|
| `story-audiobook-native.exe` | 58.140.043 | `20735b222cfc2935a3e64595f1ee884de8af13115d5703a4b443611e0a89c629` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 65.032.428 | `d95513de7165a7315afbdb18bd644b0154addbc541febf86fc0cc76d7a8cb8b1` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 16.334.629 | `0afa9a8bb7a21504ce2fae6803d580c8fa1e1b91841b7be447e1384273298812` |

- Lượt release đầy đủ đạt 178 kiểm thử, 0 lỗi, gồm kiểm tra dán văn bản qua Slint rồi đọc lại, lưu tùy chọn, thử giọng CPU/CUDA, hủy và thử lại trên dữ liệu tạm. Lọc riêng helper tiến trình và ca tải model từ Internet. Xem `target/e2a-full1.log`. Cargo fmt và Clippy với `-D warnings` đạt trong `target/e2a-lint2.log`.
- Kiểm tra Slint Viewer 1.19.1, ảnh cửa sổ nhập và sản xuất ở 660, 930 và 960 px. Chưa thử hộp thoại chọn nhiều tệp bằng chuột trên máy sạch.
- Đạt 36 kiểm tra đóng gói, 64 kiểm tra cập nhật portable, kiểm tra mã băm và năm lượt mở ZIP. Các lần lấy mẫu thấy Studio dùng 31,61–31,69 MiB, không có tiến trình con hoặc cổng TCP lắng nghe. Cả 14 tệp mẫu giữ nguyên. Kiểm tra cửa sổ chọn model VI/EN và khóa bảo trì đạt. Xem `target/e2a-pkgtests.log` và `target/e2a-pack8.log`. Chưa chạy bộ cài ứng dụng trên máy sạch.

## Cài bộ đọc trong bản thử m6-internal-07

Bộ cài tương tác yêu cầu chọn ít nhất một trong năm bộ đọc CPU. Cài đặt im lặng bỏ qua bước tải. Người dùng có thể cài thêm trong **Cài đặt → Cài thêm model TTS** hoặc từ Start. [Hướng dẫn sử dụng](README.md#chọn-bộ-đọc-tts) có dung lượng dự tính và vị trí lưu. Thử nghiệm dùng thư mục tạm, không cài Studio lên máy chính.

- Trang chọn của Inno dùng ô đánh dấu độc lập. Bài thử biên dịch phần tạo trang và tạo tham số trong một bộ thử riêng không chứa tệp ứng dụng. Các trường hợp bỏ trống, chọn một, chọn nhiều, chọn tất cả và cài im lặng đều tạo đúng tham số. Chưa kiểm tra thao tác thủ công từ đầu đến cuối trên máy sạch.
- Worker phải nạp thành công trước khi ghi dấu đã cài. Đã thử tải thật, giải nén MSI của eSpeak NG trên đường dẫn có dấu và khoảng trắng, sửa tham chiếu cache Hugging Face của VieNeu và kiểm tra nạp lại. Lượt cài chung VieNeu và eSpeak NG đạt trong `target/tts-vi.log`. WAV thử riêng có 99.840 và 33.029 khung âm thanh. OmniVoice CPU tải và nạp thành công trong `target/tts-omni.log`. Lượt này chưa tạo giọng mới bằng bản CPU.
- Bản trung gian 06 phát hiện đường dẫn Windows có dấu khiến Kaldi không mở được tệp quy tắc của Kokoro. Worker mới dùng tên tệp tương đối khi nạp gói có đường dẫn không phải ASCII hoặc có dấu phẩy. Tự khôi phục thư mục làm việc kể cả khi nạp lỗi. Đã chạy 89 kiểm thử Python trong `test_tts_assets.py` và `test_tts_installer.py`, gồm hai ca hồi quy này.
- Lượt tải lại từ đầu trên đường dẫn có dấu trong `target/tts-ks2.log` đã cài chung Kokoro và Supertonic 3, nạp worker và tạo WAV lần lượt 42.364 và 89.088 khung. Thử gọi cài lại cả hai không phát sinh bước tải. Các lượt thử dùng dữ liệu tạm. Kiểm tra nạp model và số khung chưa đánh giá chất lượng phát âm.
- Studio và bộ cài giữ phiên bản 0.1.0-alpha.1 của bản thử nội bộ. Dùng tên thư mục bản dựng và SHA-256 để phân biệt. Bản này chưa ký và không kèm FFmpeg hay FFprobe.

Thư mục `target/packaging/m6-internal-07/` chứa hai gói và mã băm. Chỉ dùng nội bộ. Không chia sẻ `cargo-metadata.private.json`.

| Tệp | Byte | SHA-256 |
|---|---:|---|
| `story-audiobook-native.exe` | 56.867.863 | `6ae9d261e1a81ecc858bb56204312672fbf1fee14228aad5c2f287943c858ef2` |
| `reader-mcp.exe` | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 63.759.644 | `548eef56d38293d7b575773395303b88d0d3dcbe432e77c23c58b1b7e032112b` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 16.206.449 | `b9b5d6e600c2b927f378d67165d48ff44adb3f7d53a156eb3f2a279875d84d22` |

Đã kiểm tra tệp kê khai, nội dung ZIP và hai tệp SHA-256. Xem `target/pack7.log` và `target/package-tests7.log`. Đạt 36 kiểm tra đóng gói và 64 kiểm tra cập nhật. Danh sách Cargo vẫn có 413 gói và 52 mục cần rà soát, chưa bao gồm các wheel tải thêm.

Bản ZIP đã mở và đóng Studio năm lần, không thấy tiến trình con hoặc cổng TCP lắng nghe tại các lần lấy mẫu. Cả 14 tệp Lighthouse giữ nguyên SHA-256. Hai cửa sổ chọn model VI và EN mở và đóng thành công, không khởi chạy worker khi chưa chọn cài. Xem `target/launch7b.log`. Lượt đầu trên bản 06 báo có tiến trình con hoặc cổng lắng nghe, chưa phân biệt được hai trường hợp. Không tái hiện khi chạy lại bản 06 hoặc thử bản 07.

Cargo fmt, Clippy nghiêm ngặt và build release đạt trong `target/tts-final2.log`. Lượt đó vượt 1,2 giây khi khởi động worker giả trong `fake_worker_timeout_terminates_worker`. Chưa xác định nguyên nhân dao động. Giữ nguyên ngưỡng, chạy lại toàn bộ trong `target/tts-final3.log` đạt 171 ca, 0 lỗi. Lọc riêng helper tiến trình và bài tải thật, các lượt tải thật được ghi riêng ở trên. Ruff và Slint Viewer đạt.

## Bản Windows đã kiểm tra trước đó · m6-internal-05

Thư mục `target/packaging/m6-internal-05/` chứa bộ cài, ZIP và tệp `.sha256` đi kèm. Không chia sẻ tệp `cargo-metadata.private.json`. Bản dựng tham chiếu này chưa ký. SHA-256 dùng đối chiếu nội dung, không chứng minh danh tính nhà phát hành.

| Tệp | Byte | SHA-256 |
|---|---:|---|
| `story-audiobook-native.exe` | 56.058.238 | `09711c7e39eeca7df4d0c6e57613525e9dac0dbb3dcb4fa6b17bbace574d23a6` |
| `reader-mcp.exe` | 2.989.730 | `5c5f023f8efed1980dbae236356827a3a591febf47291b4e8748e0602c9e742a` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-portable.zip` | 62.948.990 | `4da0637f6a709ca5519173d83b1af5ffe20a9c7941063b398750276e44ebc887` |
| `StoryAudiobook-Native-0.1.0-alpha.1-internal-setup.exe` | 16.072.384 | `01af24b47d67be741162f204dc35f37aa64c63603a1e776bf155ac99ab3b991d` |

- `target/workspace-check12.log` ghi 168 kiểm thử release đạt, 0 lỗi, 0 bỏ qua, gồm 18 kiểm thử Studio. Đã chạy các ca cần thiết bị, GPU và pykakasi. Lọc riêng `process_child_helper` vì nó được các ca kiểm thử tiến trình gọi với tham số riêng. Cargo fmt, Clippy với cảnh báo thành lỗi, Ruff và Slint Viewer đều đạt. Slint thông báo chưa chọn edition tường minh.
- `target/packages-final5.log` ghi 33 kiểm tra đóng gói và 64 kiểm tra cập nhật đạt. Chữ ký dùng trong kịch bản cập nhật thành công là chữ ký thử. Đã chặn cập nhật bằng EXE thực chưa ký. Danh sách giấy phép có 413 gói, trong đó 52 gói được đánh dấu cần xem xét.
- `target/preview-05.log` ghi cả hai EXE từ ZIP khớp bản release, cùng phiên bản tệp 0.1.0.1. Bảo trì chặn khởi động, Studio đang chạy chặn thay thư mục. Thử mở và đóng năm lần trên Lighthouse. Cả 14 tệp giữ nguyên SHA-256. Không thấy tiến trình con hay cổng TCP lắng nghe tại các lần lấy mẫu. Windows trả handle cửa sổ sau 80,42 ms lần đầu và từ 25,57 đến 37,26 ms trong bốn lần tiếp. Working set sau 700 ms từ 31,57 đến 31,61 MiB. Không xóa cache hệ điều hành.

### Reader và tài nguyên khi tạo giọng

Năm lượt chạy riêng trên Lighthouse, mỗi lượt chuyển 40 chương theo vòng lặp. Bật `READER_MEASURE_AUDIO=1` để chờ kiểm tra MP3 trước khi dựng ảnh. Mốc bắt đầu ở lúc tạo giao diện Slint trong tiến trình thử. Đây là một phép đo khác với số đo handle của EXE portable. Mỗi dòng tính P95 trên 40 thao tác trong lượt đó. Nhật ký ở `target/reader-05.log`.

| Lượt | Reader có khung hình đầu (ms) | Audio đầu sẵn sàng (ms) | Đổi chương trung vị (ms) | P95 (ms) |
|---|---:|---:|---:|---:|
| 1 | 97,99 | 83,02 | 18,01 | 23,40 |
| 2 | 90,88 | 77,71 | 18,61 | 25,49 |
| 3 | 79,68 | 69,21 | 17,94 | 21,06 |
| 4 | 98,98 | 87,32 | 18,42 | 21,42 |
| 5 | 95,74 | 76,91 | 20,78 | 27,14 |

Đo CUDA riêng từng ca trên RTX 5060 Ti, một lượt mỗi ca. [Measure-Workers.ps1](tools/Measure-Workers.ps1) lấy tổng working set của các tiến trình Python con và bộ nhớ đang dùng trên **toàn bộ GPU 0**. Đỉnh là giá trị lớn nhất lấy mẫu được, có thể bỏ lỡ đỉnh ngắn. Các ứng dụng khác cũng sử dụng GPU. Cột VRAM không đo riêng từng tiến trình. Thời gian gồm tải model, thử nghiệm và dọn dẹp. Xem `target/worker-05b.log`.

| Kịch bản | Số mẫu | Thời gian (giây) | RAM Python tối đa (MiB) | VRAM trước khi chạy (MiB) | VRAM tối đa (MiB) |
|---|---:|---:|---:|---:|---:|
| VieNeu đọc một câu tiếng Việt | 31 | 14,73 | 2.192,57 | 2.880 | 3.654 |
| OmniVoice thiết kế, đọc và kiểm tra lưu trữ giọng | 42 | 21,09 | 2.228,02 | 2.758 | 6.018 |

## Mốc đối chiếu mã nguồn

Commit WebApp là `44f7c1a` cùng hai thay đổi về thứ tự prompt trong working tree. SHA-256 dưới đây tính trên tệp tại máy thử. SQLite sinh ID và thời gian theo từng lần, nên đối chiếu dữ liệu logic và so sánh mã băm từng tệp trước và sau khi đọc trên cùng một bản sao.

| Tệp | SHA-256 |
|---|---|
| `src/story_audiobook/chat/prompt_wire.py` | `3594f467f11c6668324efd7dcd1893f0bd89e0110bf4314cdc315779d89bfcb4` |
| `tests/test_prompt_wire.py` | `1fc64a58b51fe9e06deb9db567ddd1cd5591fc757c5b58456f1979413eb9953b` |
| `native/tools/make_demo.py` | `9f8f0dfba28ddafd9870a07d7717cd7be5951dc302f824f066a463e9a8c15c6d` |
| `native/target/m2-demo/expected.json` | `cfdfec6a97369db0463c170587fa14cd4035f0150c8cb7481fe44212de51d91d` |
| `native/Cargo.lock` | `53fc80a5e18acd804e362d884e8c42680f6dc47cc64ad8148d0f3fd60c38e075` |

## Dữ liệu kiểm chứng

Các tệp trong `target/` chỉ nằm trên máy thử. Lệnh tái tạo ở [README](README.md) và [packaging](packaging/README.md). Không đưa database, nội dung sách, khóa, đường dẫn riêng hay metadata Cargo nội bộ vào gói chia sẻ.

- Bộ tham chiếu Python 24 tệp ghi nhận 555 đạt, 2 lỗi do chờ quá hạn và 2 bỏ qua do quyền symlink. Hai ca quá hạn chạy lại riêng cùng đạt trong 7,19 giây. Chưa xác định nguyên nhân dao động. Xem [chi tiết](WEB_BASELINE.md).
- Kiểm thử nghiệp vụ dùng dữ liệu tổng hợp và máy chủ giả. Credential Manager được thay bằng backend tạm trong kiểm thử. Không gọi API trả phí. Các phép thử mô hình dùng dữ liệu và GPU cục bộ.
- Kiểm tra tệp model trên máy phát triển cho VieNeu CPU và CUDA khớp 14 tệp mỗi cấu hình. OmniVoice khớp 8 tệp mỗi cấu hình. eSpeak NG đạt kiểm tra cấu trúc đã khai báo. Môi trường Python hiện có được báo `Unmanaged`. Không suy ra rằng bản cài mới sẽ tự cài đủ thành phần này.
