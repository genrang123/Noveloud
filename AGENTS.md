# Hướng dẫn cho agent Noveloud

## Phạm vi Rust Native

- Chỉ làm việc trên `native/` của repo hiện tại khi phân tích, dọn mã, phát triển, build, kiểm thử và đóng gói Noveloud. Chạy Cargo từ `native/` với [workspace Rust](native/Cargo.toml) tại đây. Không đồng bộ mã sang bản sao khác.
- Mã Rust nằm trong `native/crates/`, giao diện Slint trong `native/ui/`. WebApp cũ và bộ kiểm thử của nó nằm ngoài phạm vi, trừ khi người dùng yêu cầu rõ.
- `D:\Noveloud` là bản đã cài. Giữ nguyên ứng dụng, model, giọng và dữ liệu thật. Dùng thư mục tạm và dữ liệu mẫu riêng để kiểm thử.

## Phân công qua T3

Dùng GPT-6.3-Astra cho phiên chính. Khi giao việc cho Gemini Helium, đặt `target.options.thought_level` theo bảng.

| Model | `target.providerInstanceId` | `target.model` | `thought_level` | Nhiệm vụ |
|---|---|---|---|---|
| GPT-6.3-Astra | `pi` | `magpie/codex/gpt-6.3-astra` | — | Phân tích yêu cầu, quyết định kiến trúc, chia việc, chẩn đoán lỗi khó và rà soát trước khi tích hợp. |
| Gemini Helium | `helium` | `gemini-helium` | `xhigh` | Triển khai tính năng chính, khảo sát mã nguồn, chẩn đoán lỗi, viết kiểm thử, cập nhật tài liệu và đóng gói theo phạm vi được giao. |

Khi chia việc, chỉ rõ phạm vi tệp và kết quả cần kiểm chứng cho từng tác vụ. Nếu lỗi cục bộ đòi hỏi thay đổi kiến trúc, dữ liệu lưu trữ hoặc cơ chế gửi lại yêu cầu, chuyển kết quả tái hiện cho Astra quyết định hướng sửa và giao Gemini Helium triển khai. Nếu T3 thiếu model, provider hoặc mức suy luận đã chỉ định, báo rõ cho người dùng trước khi thay đổi.

## Rà soát bắt buộc sau khi giao việc

GPT-6.3-Astra phải trực tiếp đọc và rà soát toàn bộ thay đổi mã nguồn của mọi subagent trước khi tích hợp hoặc báo hoàn tất, kể cả phần việc đang dở của tác vụ bị dừng. Nếu phiên chính dùng model khác, giao lượt rà soát cho GPT-6.3-Astra qua Pi.

- Đối chiếu mã thực tế với yêu cầu, kiểm tra rủi ro hồi quy, tính tương thích và độ bao phủ kiểm thử.
- Sau khi xử lý phát hiện, Astra rà soát lại phần đã sửa và xác nhận kết quả kiểm thử liên quan.
- Báo cáo của subagent, kiểm thử đã đạt và lượt rà soát của model khác không thay thế bước rà soát của Astra.

## Chia sẻ tài nguyên

- Khi nhiều agent cùng làm, giao một người chạy mỗi bộ kiểm thử nặng trên cùng phiên bản mã và cấu hình. Chia sẻ lệnh, kết quả và phần bỏ qua. Chạy lại sau khi mã liên quan hoặc môi trường thay đổi.
- Trên Windows, chạy tuần tự các lượt build Studio, kiểm thử toàn workspace và tổng hợp bằng model thật qua `native/tools/Invoke-HeavyCheck.ps1`. Ví dụ từ `native/` trong PowerShell đã cấu hình Rust, dùng `.\tools\Invoke-HeavyCheck.ps1 { cargo test --locked --workspace }`. Chỉ lệnh qua script trong cùng phiên Windows mới chia sẻ khóa. Giữ nguyên thư mục cache và chạy kiểm thử crate bị ảnh hưởng trước.
- Khi nhà cung cấp agent báo hết hạn mức, ghi lại phần đã xong và thời điểm thử lại nếu có. Tránh mở nhiều phiên gửi lại cùng tác vụ trong thời gian chờ. Tiếp tục các bước cục bộ còn làm được.

## Kiểm chứng

- Xem [hướng dẫn build Native](native/README.md#build-từ-mã-nguồn) để cấu hình công cụ và [hướng dẫn đóng gói](native/packaging/README.md) khi tạo bản phát hành.
- Khi sửa Rust, chạy `cargo fmt --all --check` và `cargo test --locked -p <tên-crate>` cho từng crate bị ảnh hưởng. Khi sửa giao diện hoặc kết nối Slint với Rust, dùng skill `slint` tại `.agents/skills/slint/SKILL.md` và chạy các bài kiểm thử Studio liên quan trong `story-audiobook-native`. Nếu máy chưa có skill, xem nguồn và phiên bản trong [skills-lock.json](skills-lock.json).
- Studio nhúng các worker TTS trong `native/worker/` theo từng byte. Giữ nguyên cả dấu xuống dòng khi không cần sửa worker. Nếu sửa, chạy `python -I -S -B worker/test_standalone.py` từ `native/` và `ruff check <file>` hoặc `pyright <file>` cho từng tệp Python đã sửa.
- Khi cần kiểm thử tương thích với dữ liệu cũ, dùng bộ tham chiếu tách biệt do [Use-TestReference.ps1](native/tools/Use-TestReference.ps1) tạo. Báo rõ các kiểm thử đã chạy, kết quả và phần bỏ qua.
