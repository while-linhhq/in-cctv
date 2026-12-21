# Snapshot kỹ năng tham chiếu

Thư mục này là bản lưu tĩnh để **tham khảo** các skill được cài trong môi trường phát triển. Nó **không** phải plugin, bundle, gói cài đặt hay nguồn phát hành chính thức.

- Các file ở đây **không tự nạp** và không được đăng ký với skill loader của DSH, Claude Code hay agent runtime nào khác. Việc tồn tại trong repository không làm các skill xuất hiện trong danh sách skill.
- Đây là snapshot tách riêng để tránh shadow các skill hệ thống. Không thêm thư mục này vào đường dẫn khám phá skill của runtime.
- Luôn cài đặt và cập nhật skill từ nguồn chính thức. Không coi bản sao này là bản cài đặt đầy đủ.

## Nguồn và phiên bản

| Nhóm | Nội dung snapshot | Số skill | Số tệp | Phiên bản / revision | Nguồn chính thức |
|---|---|---:|---:|---|---|
| Superpowers | [superpowers/skills/](superpowers/skills/) | 15 | 75 | `6.4.1` (theo package và plugin manifest) | [obra/superpowers](https://github.com/obra/superpowers) |
| Caveman | [caveman/skills/](caveman/skills/) | 7 | 22 | Bản cài cục bộ trong `.agents/skills/`; **revision chưa xác định** | [JuliusBrussee/caveman](https://github.com/JuliusBrussee/caveman) |
| DSH Office | [dsh-office/skills/](dsh-office/skills/) | 4 | 4 | `@deepseek-ai/dsh-skill-office` `0.2.2-rc.5`, thư mục `assets/` | [deepseek-ai/deepseek-harness](https://github.com/deepseek-ai/deepseek-harness) (`packages/skill/skill-office`) |
| DSH agent preset (`dsh-doc`) | [dsh-agent-preset/skills/dsh-doc/](dsh-agent-preset/skills/dsh-doc/) | 1 | 43 | `@deepseek-ai/dsh-agent-preset` `0.2.2-rc.5`, thư mục `skills/dsh-doc/` | [deepseek-ai/deepseek-harness](https://github.com/deepseek-ai/deepseek-harness) (`packages/preset/agent-preset`) |

Tổng: **27 skill**, **144 tệp nội dung skill**, **4 tệp `LICENSE`**, cộng README này thành **149 tệp thường**.

Các tệp skill được chép nguyên trạng theo đúng đường dẫn tương đối. Không chép symlink, cache, file ẩn, metadata cá nhân, hay secret. Không có script nào trong snapshot được chạy.

## Giấy phép

Bản sao nguyên văn của từng license nằm tại gốc nhóm:

| Nhóm | Tệp | Giấy phép / bản quyền |
|---|---|---|
| Superpowers | [superpowers/LICENSE](superpowers/LICENSE) | MIT, Copyright (c) 2025 Jesse Vincent; chép từ package root. |
| Caveman | [caveman/LICENSE](caveman/LICENSE) | MIT, Copyright (c) 2026 Julius Brussee; chép từ bản cache caveman ở revision `0d95a81d35a9`. |
| DSH Office | [dsh-office/LICENSE](dsh-office/LICENSE) | MIT, Copyright (c) 2026 DeepSeek; chép từ package `@deepseek-ai/dsh-skill-office`. |
| DSH agent preset | [dsh-agent-preset/LICENSE](dsh-agent-preset/LICENSE) | MIT, Copyright (c) 2026 DeepSeek; chép từ package `@deepseek-ai/dsh-agent-preset`. |

Revision `0d95a81d35a9` chỉ là nguồn của bản sao license Caveman. Revision của bản cài cục bộ trong `.agents/skills/` chưa được xác định, nên không có khẳng định rằng các skill Caveman và license này đến từ cùng một revision.

Các giấy phép trên chỉ áp dụng cho phần nội dung tương ứng trong snapshot này; chúng không xác lập hay thay đổi giấy phép của repository nào chứa snapshot.

## Phụ thuộc bên ngoài và giới hạn

Snapshot chỉ chứa các tệp skill. Các thành phần chạy, khai báo plugin, hook, command, agent, installer và công cụ Office **không được chép**. Vì vậy, chỉ đọc các file Markdown này là không đủ để tái tạo hành vi của bản cài đặt đầy đủ.

### Superpowers

- Không chép plugin manifest, hook, adapter theo nền tảng, script khởi chạy ở package root, cấu hình extension hay bộ test của plugin.
- Cần runtime có skill loader cùng các công cụ đọc/ghi file, shell và thực thi lệnh. Phần lớn workflow nhiều bước cần thêm công cụ subagent/Task.
- Một số workflow cần Node.js hoặc trình duyệt: brainstorming có visual companion dạng server; writing-skills có script dựng graph. Các script đi kèm chỉ để tham khảo, chưa được chạy hay kiểm chứng trong snapshot.
- `diagnosing-superpowers` cần quyền đọc transcript/session log và có thể cần truy cập GitHub. Việc tự khởi động và nhắc dùng skill do hook/plugin bên ngoài cung cấp sẽ không hoạt động nếu chỉ có thư mục `skills/`.

### Caveman

- Không chép installer, plugin manifest, hook, slash command, agent definition hay các phần plugin nằm ngoài thư mục `skills/`.
- `caveman-stats` được cung cấp bởi `hooks/caveman-stats.js` thông qua `hooks/caveman-mode-tracker.js` và đọc session log JSONL của Claude Code; thiếu hook thì không có kết quả thống kê được tự động chèn.
- `caveman-compress` có các script Python đi kèm nhưng chúng chưa được chạy hay kiểm chứng. **Cảnh báo:** theo [caveman-compress/SECURITY.md](caveman/skills/caveman-compress/SECURITY.md), khi chạy, các script này có thể gửi nội dung tệp tới Anthropic API (qua Python SDK hoặc `claude` CLI) để xử lý; chỉ chạy nếu chấp nhận gửi nội dung tới dịch vụ/model bên ngoài. Việc cần Python và môi trường thực thi vẫn là phụ thuộc bên ngoài.
- `cavecrew` cần công cụ subagent và các agent definition như `agents/cavecrew-investigator.md`, `agents/cavecrew-builder.md`, `agents/cavecrew-reviewer.md`; các file này không có trong snapshot. Một số liên kết Markdown tương đối trong nội dung gốc trỏ ra ngoài thư mục skill và sẽ không phân giải được nếu chỉ có snapshot.
- Tự động bật/tắt, ghi nhớ chế độ và các lệnh `/caveman*` phụ thuộc plugin/hook cài chính thức, không phải chỉ nội dung skill.

### DSH Office

- Chỉ có bốn tệp `SKILL.md` (skill điều phối `office`, cùng `office-docx`, `office-pptx`, `office-xlsx`). Không có runtime `lib/`, `src/`, locale hay mã cài đặt package.
- Để dùng đầy đủ cần runtime/plugin công cụ Office tương ứng trong DSH: plugin `@deepseek-ai/dsh-tool-office` (dùng dịch vụ `@deepseek-ai/dsh-office-kit`) cung cấp các công cụ `office_render`, `office_convert` và `office_recalculate`; package `@deepseek-ai/dsh-skill-office` chỉ cung cấp nội dung skill. Ngoài ra cần skill loader, công cụ file, shell và `present`.
- Các hướng dẫn tạo/sửa tài liệu dựa vào môi trường Python có các thư viện như `python-docx`, `python-pptx`, `openpyxl` và `pandas`. Không có các thành phần này, snapshot không thể tạo, chuyển đổi, tính lại hay render tài liệu.

### DSH agent preset — `dsh-doc`

- Chỉ chép skill `dsh-doc`, không chép runtime, package `lib/`, locale hay cấu hình agent preset.
- Skill trả lời theo tài liệu và source của bản DSH đang cài tại runtime. Snapshot này không chứa tài liệu DSH, không phải bản tài liệu đóng băng và có thể lệch với phiên bản DSH hiện tại.
- Cần DSH runtime cùng các công cụ file/đọc skill; một số trường hợp dùng thêm `cordis_inspect_*`, công cụ browser hoặc kiểm tra Web UI. Việc không có các công cụ đó chỉ làm giảm khả năng kiểm chứng, không biến nội dung snapshot thành nguồn sự thật độc lập.

## Cập nhật snapshot

Không sửa tay các bản sao này để nâng cấp skill. Hãy cập nhật từ nguồn chính thức:

1. Superpowers: cài/cập nhật plugin từ repository hoặc marketplace chính thức.
2. Caveman: cài/cập nhật bằng installer/plugin chính thức.
3. DSH Office và `dsh-agent-preset`: nâng cấp DSH để nhận đúng phiên bản package.

Sau khi nguồn chính thức thay đổi, thay snapshot theo một quy trình có kiểm tra phiên bản, license, danh sách tệp, checksum và việc không có symlink hoặc dữ liệu nhạy cảm.

## Kiểm đối snapshot

- So khớp đường dẫn tương đối và nội dung từng tệp với nguồn: 75/75 Superpowers, 22/22 Caveman, 4/4 Office, 43/43 `dsh-doc`.
- Bốn bản `LICENSE` trùng từng byte với nguồn tương ứng.
- Không có symlink (do đó không có symlink tuyệt đối hoặc symlink hỏng), file ẩn, cache hay secret trong snapshot.
