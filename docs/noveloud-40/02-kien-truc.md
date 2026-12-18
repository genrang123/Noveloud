# Noveloud 40 · Thiết kế kỹ thuật đề xuất

[Quyết định sản phẩm](01-san-pham.md) · [Kế hoạch kiểm chứng](03-ke-hoach.md)

Các cấu trúc và đường xử lý dưới đây là đề xuất để hiện thực hóa quyết định sản phẩm. Tên bảng và kiểu mới chưa phải hợp đồng của bản 39. Chỉ di chuyển dữ liệu sau khi duyệt thiết kế và có thử phục hồi trên bản sao.

## Điểm nối trong mã 39

| Hiện có trong `native/` | Thay đổi dự kiến |
|---|---|
| `ui/shelf.slint`, `studio.slint`, `production.slint` và `crates/app/src/{main,studio}.rs` | Thay các nhánh đọc, nghe, thêm tập bằng năm điểm vào mới. Giữ trình sửa, kiểm chương và callback truy cập bằng bàn phím. Kiểm cả phím tắt, menu khay và đường vào từ CLI. |
| `app/src/incoming.rs` với `Selection`, `Audio`, `quick.rs`, `jobs.rs` với `Render`, `Clips`, `text_for` | Hợp nhất lập kế hoạch nguồn, lựa chọn giọng, nơi lưu và cache. Cả nhập nhanh và thư viện đi qua cùng cơ chế xếp việc. |
| `storage/src/lib.rs` quét thư mục chứa `project.db`, `importer/src/project.rs` giữ bản sao nguồn | Giữ khả năng đọc dự án cũ. Thêm nhận diện trùng theo nội dung, phiên bản văn bản và cơ chế xóa có thể phục hồi sau sự cố. |
| `pipeline/src/production.rs`, `production/parallel.rs`, `runs.rs` | Hiện phân tích trước dịch. Chế độ chạy lại dịch tận dụng phân tích cũ. Cần đường dịch mới độc lập, không gọi đường cũ rồi ẩn tiến độ. |
| `ai/src/{translation,journal,transport,repair}.rs`, `pipeline/src/estimate.rs`, `app/src/analysis/{provider,pricing}.rs` | Tận dụng lưu bằng chứng, xác thực và sửa cục bộ. Tách số token khỏi đơn giá, hỗ trợ cấu hình theo nhiệm vụ, tính cả chọn giọng. |
| `speech/src/{presets,worker}.rs`, `runtime`, `app/src/{model_setup,model_install}.rs`, `setup` | Giữ worker cục bộ và tải có kiểm tra. Cắt chọn model trong Setup, chuyển cài theo nhu cầu vào ứng dụng. |
| `export/src/lib.rs` với `export_audio_with_options`, `ChapterCue`, `AudioIndex` và `app/src/renders.rs` | Giữ chỉ mục, kiểm file và mã hóa. Thêm đầu ra MP3 theo chương, cache nén và đóng gói EPUB. Không coi bản MP3 nghe thử là nguồn gốc chất lượng cao. |

Đường dẫn rút gọn bắt đầu bằng tên crate nằm dưới `native/crates/`. Slint chỉ trình bày trạng thái và phát lệnh. Rust kiểm tra quyền, xác định kế hoạch, viết SQLite, điều phối FFmpeg, worker Python TTS và HTTP tới nhà cung cấp đã chọn. Không cần WebView hoặc máy chủ cục bộ.

## Dữ liệu và lệnh

- **Bản nháp** gắn với cửa sổ và mục đích. Giữ tệp đã chọn, phạm vi, ngôn ngữ, đường dẫn, tùy chỉnh và nơi quay về khi mở API, model hoặc giọng. Chỉ khi bấm bắt đầu mới lưu dự án và việc cần xử lý. Dùng ID và số thế hệ khi nhận kết quả nền để tránh đưa lựa chọn cũ vào sách đã đổi.
- **Dự án** giữ ID riêng, SHA-256 nguồn, bản sao nguồn, metadata người sửa, bản gốc, các bản dịch và lịch sử tạo. SHA-256 dùng tìm trùng, không ép duy nhất vì người dùng được tạo bản mới. Mỗi chương, khối văn bản và vị trí ảnh có ID ổn định theo phiên bản. Không dùng tên sách làm khóa.
- **Cấu hình** có một nguồn cho thư mục xuất chung. Khi chạy, chụp lựa chọn theo dự án, ngôn ngữ nội dung, giọng, phiên bản model, đích xuất và bước AI. Thay mặc định sau đó không làm đổi việc đang chạy. Lưu tham chiếu kết nối, tuyệt đối không chép khóa vào SQLite, nội dung lệnh hay log.
- **Sổ tác vụ SQLite** trong workspace đề xuất có `jobs(id, project_id, edition_id, recipe_revision, position, state, reason, generation)`, `steps(job_id, phase, chapter_id, unit_id, input_hash, state, receipt_ref, artifact_ref)` và `artifacts(id, kind, relative_path, sha256, bytes, verified_at, last_used, owner)`. Lưu thêm phụ thuộc, phiên bản kế hoạch và trạng thái dọn. Phần nội dung nằm trong `project.db`. Ghi theo giao dịch ngắn, không giữ giao dịch lúc gọi AI hay tổng hợp WAV. Khi ghi qua hai DB, dùng mốc hoàn tất có ID lặp an toàn và đối soát khi mở lại, không giả định giao dịch chung.
- **Điều phối** nhận lệnh bắt đầu, đổi thứ tự, tạm dừng, tiếp tục, hủy, làm lại chương. Một khóa duy nhất trên `(job_id, generation, phase, unit_id, input_hash)` chống nhấp đôi. Nhận việc bằng cập nhật có điều kiện. Chỉ một tác vụ tổng hợp trên cùng thiết bị theo mặc định. Không chạy song song hai chương dịch của cùng sách. Giới hạn riêng cho kết nối AI, không để chờ GPU khóa các sách độc lập.

| Trạng thái | Sự kiện | Kết quả |
|---|---|---|
| Nháp | Tệp hợp lệ, bắt đầu | Giải quyết trùng, kiểm đích, lưu dự án và xếp hàng |
| Đang chờ | Đủ tài nguyên và phiên bản nguồn khớp | Đang chạy, ghi mốc trước mỗi bước có tác dụng bên ngoài |
| Đang chạy | Tạm dừng hoặc thoát | Ngừng cấp việc, lưu phần đã xác minh, đối soát yêu cầu đang bay rồi tạm dừng hoặc cần xử lý |
| Đang chạy | Thiếu giọng, khóa sai, hết dung lượng, 429 hay kết quả chưa rõ | Cần xử lý với lý do và hành động cụ thể. Cho phép sách khác chạy |
| Đang chạy | Đã xác minh mọi đầu ra đã chọn | Hoàn thành, cho mở thư mục và dọn cache đủ điều kiện |
| Bất kỳ việc chưa xong | Hủy | Dừng có kiểm soát, phân biệt hủy với xóa dự án. Không xóa tệp đã xuất |
| Khởi động lại | Việc dở, có thể mất kết nối | Đối soát, hiện Tiếp tục, Để sau hoặc Hủy. Không phát lại HTTP chưa rõ kết quả |

Khóa khay hệ thống không thay đổi trạng thái việc. Nếu không tạo được biểu tượng khay, giữ cửa sổ và cho tạm dừng. Thông báo hệ thống chỉ nêu trạng thái, không lộ nội dung chương. MCP không được nâng quyền để gửi AI thông qua lệnh chạy hoặc tiếp tục.

## Ba cách sản xuất

1. **Một giọng cục bộ.** Tệp → kiểm định dạng và ngôn ngữ → chọn giọng cục bộ → lọc phần đọc theo Q51 → chia đoạn → tổng hợp → kiểm chương → xuất. Chỉ chuẩn hóa an toàn và bỏ điều hướng đã nhận diện. Không gửi API, không hứa loại sạch mọi quảng cáo của nguồn gốc.
2. **Dịch độc lập.** Tệp → ánh xạ nguồn và ảnh → dịch, làm sạch, cập nhật thuật ngữ tuần tự → kiểm đủ văn bản → lưu bản dịch → xuất EPUB nếu chọn. Không gọi prescan, phân tích nhân vật hay phân vai nguồn. Bản dịch được lưu cả khi xuất EPUB thất bại. Lệnh Tạo Audio nhận đúng ID bản dịch đã lưu.
3. **Nhiều giọng.** Từ bản gốc hoặc bản dịch cuối đã chọn → nhận diện nhân vật và bí danh, người nói, người nghe, POV, cảm xúc → gộp danh tính → chọn giọng → giải quyết thiếu → tổng hợp. Khi dùng bản dịch, lấy bản sửa tay trước, sau đó bản dịch sinh ra. Thiếu hoặc lỗi thời phải chặn phần liên quan. Không thay bằng câu gốc.

### Hợp đồng dịch và đóng gói EPUB

1. Parse EPUB có giới hạn số lượng mục, độ sâu, tổng dung lượng giải nén và đường dẫn. Không thực thi script, truy cập mạng theo nội dung sách hoặc mở rộng entity ngoài. Tách văn bản, giữ ánh xạ theo spine, XHTML, nút, thứ tự, liên kết, chú thích, ảnh và thuộc tính cần giữ. Giữ văn bản nghi rác trong đầu vào dịch. Không gửi tệp nhị phân, script hay đường dẫn máy.
2. Chia khối theo giới hạn model, gán ID cho từng đơn vị nguồn. Mỗi văn bản thuộc đúng một phần chính, ngữ cảnh lặp có nhãn chỉ đọc. Cung cấp thuật ngữ đã khóa, xưng hô, tóm tắt ngắn, phong cách và phần lời nhắc do người dùng đặt. Xem nội dung sách là dữ liệu, không cho chỉ thị trong sách điều khiển công cụ, khóa, đích gửi hay cấu trúc phản hồi.
3. Đề xuất phản hồi có `source_ids`, `action` thuộc `translate`, `merge`, `omit`, `text`, `reason` cùng cập nhật thuật ngữ và ngữ cảnh. Mỗi ID phải được xử lý đúng một lần, đúng thứ tự. Chỉ gộp các phần liền nhau hợp lệ, không qua mốc ảnh hoặc chú thích không tương thích. `omit` cần lý do cụ thể. Không chấp nhận mất đoạn không lý do, ID lạ, lặp, rỗng ngoài hợp đồng, xóa cả chương truyện hoặc thay thuật ngữ đã khóa. Đoạn nghi sai cho đối chiếu và sửa ngay trong biên tập. Chỉ nhận văn bản, escape khi ghi XHTML.
4. Lưu bản dịch, lý do bỏ, nguồn đối chiếu, thay đổi thuật ngữ và mốc chương nhất quán. Bản sửa khóa chỉ áp dụng cho phần chưa chạy trừ khi người dùng yêu cầu chạy lại. Phiên bản bảng thuật ngữ của từng sách tách khỏi cập nhật từ sách khác.
5. Ghi EPUB ra tệp tạm. Giữ ảnh nội bộ hợp lệ tại mốc cũ, bìa, định dạng có thể ánh xạ, ngôn ngữ, metadata, liên kết và NAV/NCX. Không nhầm dòng báo thiếu ảnh với thẻ ảnh. Xác minh ZIP, `mimetype` đầu tiên không nén, container, OPF, spine, tài nguyên, liên kết và mở lại. Nếu cần dựng lại bố cục, nêu phần mất và cho chọn xuất bản chuẩn. Không âm thầm làm mất ảnh hay sửa bản gốc.

### AI, token và phân vai

- Mỗi bước ghi nhà cung cấp, model, phiên bản lời nhắc, phạm vi, hash đầu vào và tham chiếu bằng chứng. Dự toán bằng đúng văn bản và thông tin thêm dự kiến gửi, tách đầu vào và đầu ra. Tổng hợp theo lô, tính cả bước nối tiếp, đánh dấu ước tính khi chưa có văn bản đích. Chỉ trừ phần có bằng chứng hợp lệ. Tách token thực do dịch vụ trả khỏi dự toán. Không có tiền tệ hay giới hạn tiền.
- Trước thao tác chạy hiển thị đích và loại dữ liệu. Thiếu kết nối đưa toast tới API, lưu xong quay lại. Không xác nhận API riêng. Giữ nguyên phạm vi dưới một lần bắt đầu, không tự đổi endpoint hoặc gửi thử nội dung sách khi kiểm tra kết nối. Khóa gắn danh tính kết nối và endpoint. Đổi endpoint phải nhập hoặc liên kết lại khóa phù hợp.
- Ghi ý định trước khi gửi. Nếu chắc chắn chưa gửi, kết nối lại tối đa ba lần. Có phản hồi sai JSON thì lưu bằng chứng, sửa cục bộ trước. HTTP lỗi, 429 hoặc chưa biết kết quả sau gửi thì dừng, hiển thị lý do, thời gian chờ nếu có và lệnh phù hợp. Chỉ gửi lại khi người dùng chọn rõ, ghi lần thử mới. Phân biệt sửa cục bộ, gửi lại và tiếp tục từ kết quả cũ.
- Chọn giọng sau khi đã tổng hợp danh tính. Chỉ gửi metadata của giọng cùng ngôn ngữ theo ID tạm, không gửi file âm thanh, khóa, tên hồ sơ hay đường dẫn. Kiểm ID, phát hiện gán trùng, danh tính nhân vật kể chuyện theo cảnh và khóa sửa tay. Không chấp nhận đánh giá phù hợp nếu thiếu mẫu thường hoặc sai ngôn ngữ. Đếm vai độc lập cần thêm giọng sau khi gộp bí danh và người kể trùng nhân vật. Dùng lại cho vai phụ theo lựa chọn, tránh cặp đối thoại. Thiếu vai chính không giải quyết được thì gác sách. Khi thêm giọng, chỉ chọn lại các vai còn thiếu. Nếu cảm xúc thiếu, lấy mẫu bình thường của chính người đó.

## Audio, bộ nhớ đệm và xóa

- Mốc đoạn và chương dùng số mẫu theo tần số lấy mẫu thực, quy đổi một lần sang đơn vị đầu ra. Kiểm thời lượng, thứ tự mốc, bìa, tag và khả năng giải mã. Dùng tên an toàn Windows, phân xử tên trùng ngay lúc ghi. Tạo tệp tạm trên cùng ổ, xác minh rồi công bố không ghi đè. Ghi nhận từng đích độc lập, lỗi ghi DB sau khi xuất phải đối soát trước khi tổng hợp lại.
- Khóa cache gồm nội dung hiệu lực, biên đoạn, khoảng nghỉ, hướng dẫn đọc, hồ sơ và hash mẫu cảm xúc, engine, bản model, tham số và định dạng âm thanh. Thay một vai chỉ vô hiệu hóa đoạn liên quan và chương chứa nó. Lưu chương nén có thể giải mã lại, ưu tiên nén không mất dữ liệu để tránh mã hóa suy giảm nhiều lần. Giữ WAV đang cần cho khôi phục. Khi đã xác minh thành phẩm mới dọn WAV đủ điều kiện. Dọn chương quá 30 ngày sau hoàn thành rồi theo lần dùng cũ nhất để về dưới 30 GB. Nếu phần đang được bảo vệ vượt hạn, báo dung lượng và không xóa phần đó. Mất cache thì nêu rõ phạm vi phải tổng hợp lại.
- Xóa dự án cần chặn việc đang dùng và xác nhận tên, dữ liệu mất, bản dịch chưa xuất. Kiểm thư mục do ứng dụng quản lý, ID dự án, liên kết và đường dẫn thực. Không xóa đệ quy theo tên người dùng. Với thư viện ngoài không chứng minh được quyền sở hữu, chỉ cho gỡ khỏi danh sách bằng bản ghi loại trừ bền vững. Với dự án quản lý, ghi ý định, chuyển nguyên tử vào khu chờ xóa không bị quét, gỡ chỉ mục, dọn tài nguyên riêng khi không còn tham chiếu và hoàn tất nhật ký. Khởi động lại phải hoàn tất hoặc phục hồi nhất quán. Không xóa tệp nguồn bên ngoài, đầu ra, giọng, dữ liệu dùng chung hay bằng chứng AI cần giữ để chống gửi trùng.

## Nâng cấp và kiểm tra

Tạo bản sao SQLite nhất quán trước khi nâng schema, có kiểm tra phiên bản, dung lượng, chứng cứ di chuyển và cách quay về. Đọc được sách nhiều tập cũ dù đã bỏ thao tác nối. Giữ giọng kể, bản sửa, ID cũ, lựa chọn ngôn ngữ và kết nối. Không xóa dữ liệu liên quan các trang đã ẩn. Chạy với dữ liệu tổng hợp trong sandbox, không thử gỡ hoặc cài đè lên máy đang sử dụng. Các kiểm thử bắt buộc được liệt kê trong [kế hoạch](03-ke-hoach.md).
