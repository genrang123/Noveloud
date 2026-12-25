# Hướng dẫn cho agent StoryAudiobook

## Phân công trong Pi

Chỉ dùng Pi harness cho cả phiên chính và tác vụ con. Khi giao việc qua T3, chọn `target.providerInstanceId = "pi"` và đặt `target.model` bằng ID đầy đủ trong bảng. Các tiền tố như `codex/` và `agy-cli/` là một phần của ID model trong Pi.

| Model trong Pi | ID đầy đủ | Dùng khi |
|---|---|---|
| Muse Ember 1.1 Free | `magpie/opencode-go/muse-ember-1.1-free` | Khảo sát codebase, tìm điểm vào, nơi gọi và các bài kiểm thử liên quan. |
| DeepSeek V4.1 Flash 1017 | `magpie/opencode-go/deepseek-v4.1-flash` | Xử lý thay đổi nhỏ có mẫu sẵn, như cập nhật bản dịch giao diện hoặc đồng bộ fixture. |
| GPT-6.2-Astra | `magpie/codex/gpt-6.2-astra` | Phân tích yêu cầu, lập kế hoạch và quyết định thiết kế cho thay đổi xuyên nhiều lớp. |
| Gemini 4 Hydrogen | `magpie/agy-cli/gemini-4-hydrogen` | Triển khai tính năng theo phạm vi đã chốt, từ giao diện đến API và pipeline. Khi cần suy luận sâu, dùng mức `high` của Pi nếu model hỗ trợ. |
| GPT-6.2-Sol | `magpie/codex/gpt-6.2-sol` | Chẩn đoán lỗi khó hoặc rà soát độc lập các thay đổi ảnh hưởng đến dữ liệu, tương thích và hành vi khi chạy. |
| GPT-6.1-Sol | `magpie/codex/gpt-6.1-sol` | Viết và chạy kiểm thử hồi quy tập trung, tái hiện lỗi và sửa lỗi có phạm vi rõ. |
| Orchestrator (Neon) | `magpie/agy-cli/gemini-pro-orchestrator-neon` | Điều phối các nhánh song song khi đã có kế hoạch, theo dõi phụ thuộc và tổng hợp kết quả. Dùng cấu hình mặc định của model. |

Với thay đổi nhỏ, một model phù hợp có thể làm trọn việc trong phiên Pi hiện tại. Khi chia việc, giao cho mỗi tác vụ một phạm vi tệp và kết quả cần kiểm chứng. Nếu model ưu tiên không khả dụng, chọn model Pi khác trong bảng phù hợp với tác vụ và báo rõ lựa chọn.

## Chia sẻ tài nguyên

- Khi nhiều agent cùng làm, giao một người chạy mỗi bộ kiểm thử nặng trên cùng phiên bản mã và cấu hình. Chia sẻ lệnh, kết quả và phần bỏ qua. Chạy lại sau khi mã liên quan hoặc môi trường thay đổi.
- Trên Windows, chạy tuần tự các lượt build Studio, kiểm thử toàn workspace và tổng hợp bằng model thật qua `native/tools/Invoke-HeavyCheck.ps1`. Ví dụ từ `native/` trong PowerShell đã cấu hình Rust, dùng `.\tools\Invoke-HeavyCheck.ps1 { cargo test --locked --workspace }`. Chỉ lệnh qua script trong cùng phiên Windows mới chia sẻ khóa. Giữ nguyên thư mục cache và chạy kiểm thử crate bị ảnh hưởng trước.
- Khi nhà cung cấp agent báo hết hạn mức, ghi lại phần đã xong và thời điểm thử lại nếu có. Tránh mở nhiều phiên gửi lại cùng tác vụ trong thời gian chờ. Tiếp tục các bước cục bộ còn làm được.

## Kiểm chứng

- Khi sửa giao diện web, dùng [skill `story-audiobook-qa`](.agents/skills/story-audiobook-qa/SKILL.md), chạy `.\scripts\test-web-e2e.ps1` từ gốc repo và báo cáo kết quả, gồm cả kiểm tra bị bỏ qua hoặc chưa chạy.
- Với mỗi tệp Python đã sửa, chạy `pyright <file>` hoặc `ruff check <file>` và xử lý hết lỗi mới trước khi kết thúc.
