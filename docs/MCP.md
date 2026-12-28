# Kết nối MCP với Noveloud Native

Mở Studio và chọn thư viện muốn chia sẻ. Trong phần cài đặt, bật **MCP**. Tùy chọn này mặc định tắt. Cấu hình ứng dụng khách chạy `reader-mcp.exe` qua stdio. Thay đường dẫn dưới đây bằng đường dẫn thực tế tới tệp trong bộ cài hoặc thư mục portable.

```json
{
  "mcpServers": {
    "noveloud": {
      "command": "D:/path/to/reader-mcp.exe",
      "args": []
    }
  }
}
```

Adapter kết nối với Studio đang mở qua named pipe của tài khoản Windows. Mặc định, agent có thể xem thông tin thư viện, tác vụ và lịch sử token. Chỉ bật thêm quyền khi cần và cấp cùng quyền ở cả hai đầu.

| Quyền trong Studio | Tham số thêm vào `args` |
|---|---|
| Đọc nội dung sách và bản đọc đang chọn | `--allow-text` |
| Điều khiển tác vụ được hỗ trợ | `--allow-controls` |

Tạo và ghép audio yêu cầu xác nhận trong Studio. MCP không cấp quyền gửi yêu cầu AI có tính phí. Nếu mất kết nối khi điều khiển tác vụ, kiểm tra `get_job` trước khi gửi lại.

Xem [quyền truy cập trong Studio](../native/README.md#sao-lưu-và-quyền-truy-cập) và [giao thức, danh sách công cụ và giới hạn](../native/crates/bridge/README.md).
