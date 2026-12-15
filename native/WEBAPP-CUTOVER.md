# Đối chiếu WebApp và Studio Native

Mốc WebApp là commit `55aa0d307c3bf592dbbb3df3cd47d69acf43315a` trên nhánh cục bộ `archive/webapp-before-native-29b`. Các đường dẫn Python bên dưới tính từ `src/story_audiobook/` ở mốc này. Mốc tách mã đầu tiên là [m6-internal-30](ACCEPTANCE.md#studio--m6-internal-30). Các thay đổi sau mốc này được ghi theo từng luồng bên dưới. Việc tách mã chạy độc lập và việc chuyển thư viện sản xuất có điều kiện nghiệm thu riêng.

## Các luồng cần giữ

| Điểm vào WebApp | Đường đi trong Native | Bằng chứng và phần cần kiểm tra tiếp |
|---|---|---|
| `web/service.py` · `list_projects`, `get_project_detail`, `create_project_from_upload`, `append_volume_from_upload` | [Nhập sách](crates/importer/src/), [phiên bản](crates/versions/src/), [chuyển thư viện](crates/recovery/src/adoption.rs) | Đã thử thư viện tổng hợp có nhiều lần chạy, ẩn bản 1, đổi phiên bản, tiếp tục bản dịch và mở lại. Chưa đối chiếu các sách sản xuất. Khi chuyển cần đóng WebApp và giữ nguyên nguồn. |
| `web/service.py` · `save_settings`, `probe_ai_settings`, `grant_consent`, `start_tts_install`, `delete_omnivoice_voice` | [Nhà cung cấp](crates/app/src/analysis/provider.rs), [model](crates/app/src/model_install.rs), [giọng](crates/app/src/voices.rs) | Bản sao bỏ quyền gửi AI cũ. Đã thử Credential Manager bằng định danh thử, máy chủ giả, bộ giọng CPU và khóa giọng đang dùng. Cần thử thực tế nâng cấp môi trường TTS đã cài và việc gỡ giữ dữ liệu trên máy sạch. |
| `web/studio_editing.py` · `resolve_edition_context`, `compute_sentence_edit_revision`, `compute_edition_voice_revision` | [Sửa bản đọc](crates/storage/src/editing.rs), [chỉ dẫn](crates/storage/src/editing/direction.rs), [chép sửa đổi](crates/storage/src/editing/transfer.rs) | Các bài thử kiểm tra xung đột, chọn đúng bản đọc, giữ sửa tay và vô hiệu audio. Từ bản 31, chép cảm xúc có dấu sửa tay và mốc nghỉ theo từng bản đọc. Không suy đoán cảm xúc nào do người dùng chọn ở các bản trước. Chỉ dẫn từ thư viện chuyển có phạm vi hẹp hơn sách tạo mới. |
| `web/pipeline_state.py` · `collect_uncertain_items`, `compute_scope_revision`, `evaluate_pipeline_plan` | [Lịch sử yêu cầu](crates/ai/src/journal.rs), [đọc checkpoint](crates/pipeline/src/python_checkpoints/), [tiếp tục](crates/app/src/analysis/continuation.rs) | Máy chủ giả kiểm tra trường hợp mất phản hồi, lỗi HTTP và xác nhận gửi lại. Tiếp tục dịch Python cần các nhóm đã hoàn thành liên tiếp từ đầu. Bản 32 kiểm tra tại máy một `_repair_candidate` dịch đang chờ ở nhóm kế tiếp. Dừng nếu biên, mã băm, dữ liệu hoặc trạng thái gửi không khớp. Chưa hỗ trợ bản nháp phân tích hay yêu cầu AI sửa bản nháp Python. Không xóa checkpoint để ép chạy tiếp. |
| `web/production.py` · `for_target`, `pending`, `begin`, `completed_step` và `web/service.py` · `start_run`, `pause_run`, `get_usage_runs` | [Lần chạy](crates/pipeline/src/runs.rs), [điều phối](crates/app/src/analysis.rs), [chạy song song](crates/pipeline/src/production/parallel.rs) | Đã thử dùng lại biên nhận sau khi dừng, tách lần chạy mới và cộng token. Cần đối chiếu các tổ hợp `single`, `from_phase`, `rerun_all`, phạm vi tập và lịch sử cũ. Không nối hai lần sản xuất chỉ vì cùng tên sách. |
| `pipeline/address_proposal.py` · `propose_address`, `_propose_batch` | [Quy tắc xưng hô](crates/storage/src/editing/direction/address.rs) và [dịch](crates/script/src/translation.rs) | Có quy tắc đã duyệt theo cặp một chiều, cảnh, mốc và mặc định. Gửi từ xưng hô khi bật riêng. Python có hàm đề xuất từ hai lượt thoại mẫu và kiểm thử riêng. Ở commit lưu trữ, chỉ tìm thấy lời gọi trực tiếp trong kiểm thử. Chưa xác nhận đây là thao tác WebApp thực tế. Native chưa tự đề xuất. |
| `web/m4b_export.py` · `m4b_epub_defaults`, `parse_m4b_export_multipart`, `resolve_m4b_chapter_boundaries` | [Xuất audio](crates/export/src/), [hành trình sản xuất](crates/app/src/render_tests.rs) | Studio dùng tệp cục bộ. Đã thử FFmpeg, FFprobe, M4B có chương, MP3 và tiếp tục ghép. Cần so từng trường metadata, ảnh bìa EPUB và độ lệch mốc trên sách dài. |
| `mcp_server.py` · `build_server`, `read_chapter`, `run_project`, `pause_job` | [Adapter stdio và named pipe](crates/bridge/README.md), [xử lý lệnh](crates/app/src/metadata.rs) | Đã thử bốn tổ hợp quyền. Chỉ bật khi được chọn. Phải xác nhận trong Studio để tạo hoặc ghép audio. MCP Native không cấp quyền gửi AI. Kiểm tra lại các cấu hình client cũ dùng cổng HTTP trước khi chuyển. |

## Cây mã chỉ dùng ứng dụng Native

Nhánh cục bộ `migration/native-only` bỏ mã ứng dụng Python, frontend và bộ kiểm thử WebApp. Landing page, video giới thiệu và tài liệu lịch sử vẫn ở đó. Để xem riêng mã Native mà không chuyển nhánh đang làm việc, có thể dùng `git archive migration/native-only --format=zip -o native/target/native-source.zip -- native docs/KE_HOACH_CHUYEN_DOI_NATIVE.md README.md` với tên tệp mới. Để đối chiếu SQLite trong bản xuất này, chuẩn bị thư mục tham chiếu riêng theo [hướng dẫn](README.md#kiểm-thử-khi-đã-tách-webapp).

## Quay lại WebApp mà không thay đổi cây đang mở

Từ gốc kho Git, xuất mã sang một thư mục mới. Lệnh dưới đây dùng Git Bash. Kho mới cần có nhánh lưu trữ hoặc tệp bundle đã xác minh.

```bash
set -e
ref=archive/webapp-before-native-29b
if ! git show-ref --quiet --verify "refs/heads/$ref"; then
  git bundle verify native/.backups/webapp-before-native-29b.bundle
  git fetch native/.backups/webapp-before-native-29b.bundle "refs/heads/$ref:refs/heads/$ref"
fi
test "$(git rev-parse "$ref")" = 55aa0d307c3bf592dbbb3df3cd47d69acf43315a
out=$(mktemp -d ../Noveloud-WebApp-XXXXXX)
git archive "$ref" -o "$out/source.tar"
tar -xf "$out/source.tar" -C "$out"
test -f "$out/src/story_audiobook/web/service.py"
printf '%s\n' "$out"
```

Đọc `README.md` trong thư mục vừa xuất để tạo môi trường riêng. Bản lưu Git chứa mã và tài nguyên đã theo dõi. Bản ZIP `native/.backups/before-split-29b.zip` lưu thêm bản sao nguyên byte của 811 tệp được chọn trước khi tách. Hai tệp dự phòng đều nằm trên máy phát triển. Đã kiểm tra Git bundle bằng cách nhập vào kho trống, chạy `git fsck --full`, xuất mã rồi chạy kiểm thử Python. [Kết quả và giới hạn](ACCEPTANCE.md#studio--m6-internal-32) được lưu theo bản thử. Giữ bản sao độc lập của dữ liệu người dùng, model, preset và lịch sử AI trước khi thay đổi máy.

Để quay lại sau khi thử chuyển thư viện, đóng Studio và đối chiếu yêu cầu AI đã gửi kể từ lúc sao chép. Mở nguồn WebApp ban đầu, giữ riêng thư mục `Migrations/<id>/Books` và `Backup`. Thay đổi trong Native không đồng bộ về nguồn. Không dùng bản sao cũ để tự động gửi lại yêu cầu thiếu biên nhận.
