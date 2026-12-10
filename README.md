# Termicrab

Desktop SSH client trên GPUI: quản lý host, terminal PTY tương tác, SFTP tích hợp và khung xem file log có tô màu + tail -f. Ưu tiên Linux (môi trường phát triển và kiểm thử là Linux); macOS/Windows chưa được kiểm tra.

## Tính năng

- **Vault**: mã hoá danh sách host bằng Argon2id + AES-256-GCM; mở bằng master password. Tạo vault khi chạy lần đầu.
- **Quản lý host**: thêm/sửa/xoá host, tìm kiếm, tag, port tuỳ ý, xác thực bằng password hoặc private key (+ passphrase).
- **Terminal PTY thật**: nhiều tab cho mỗi host, emulator của `alacritty_terminal`, màu ANSI/truecolor, scrollback 10.000 dòng, selection, IME, resize theo cửa sổ; hỗ trợ ứng dụng toàn màn hình như `vim`, `htop`, `tmux` (chưa kiểm chứng bằng GUI).
- **SFTP**: cây thư mục kiểu Zed (chevron, icon theo loại file, indent guide, nút hành động hiện khi hover), Upload/Download, tạo thư mục, đổi tên, xoá (có xác nhận), ẩn/hiện file dot, sắp xếp theo tên hoặc kích thước, path bar. Truyền file chia khối 4 MB, nhiều khối song song, có thanh tiến độ và nút Huỷ.
- **Xem file**: mở file từ SFTP trong cửa sổ nổi (kéo/resize được, phóng to phủ vùng duyệt, chuyển thành tab, chặn chuột không lọt xuống cây phía sau; file nhị phân chỉ hiện thông báo + nút tải), nội dung chỉ đọc, ảo hoá theo dòng, tô màu log (timestamp, level, module, key=value, JSON, stack trace Java/Python/Rust/Go/Node, ANSI), tìm kiếm regex Next/Prev, tail -f tự nhận diện truncate/rotate, cuộn ngang dòng dài. Đọc nhiều dải byte song song qua SFTP để không bị bó bởi RTT; giới hạn 256 MB (file lớn hơn chỉ xem 64 MB cuối).
- **Host key**: trust-on-first-use với hộp thoại xác nhận fingerprint SHA256; lưu vào `known_hosts` riêng của app; từ chối nếu key thay đổi.
- **Reconnect**: khi kết nối rớt, bấm Reconnect để dựng lại phiên và mở lại mọi tab của host đó (terminal là shell mới).

## Chạy

Yêu cầu Rust 1.100 (đã pin trong `rust-toolchain.toml` vì macro của `gpui-fast` cần `str::trim_prefix`), hệ thống có GPU/graphics stack cho GPUI, và `pkg-config` để build dependency.

Terminal vẽ bằng font `FiraCode Nerd Font Mono` cỡ 13px (hằng số trong `src/terminal/element.rs`). Máy không có font này vẫn chạy nhưng có thể lệch ô; app ghi `warn` vào log khi font không phải monospace.

Trên Wayland/Hyprland app đặt `app_id = "termicrab"`. Tên hiển thị là **Termicrab**; lệnh trong `PATH` vẫn là `termicrab` (chuẩn Unix).

**Cài vào `~/.local`** (binary + desktop + logo cho menu launcher):

```sh
make install
# hoặc: bash packaging/install.sh
```

Chỉ copy binary (menu sẽ hiện tên file `termicrab`, không có icon):

```sh
cargo build --release
install -m 755 target/release/termicrab ~/.local/bin/termicrab
```

Chạy không cài:

```sh
cargo run --release
```

Lần đầu chương trình hỏi master password để tạo vault. Dữ liệu nằm trong thư mục dữ liệu của app (`directories::ProjectDirs("dev", "termicrab", "termicrab")`), gồm `vault.bin` và `known_hosts`.

Trong terminal, `Ctrl+Shift+C`/`Ctrl+Shift+V` sao chép/dán, `Tab`/`Shift+Tab` do shell xử lý (hoàn thành lệnh) thay vì chuyển focus. Mở file: bấm đúp vào file trong trình duyệt SFTP.

## Dev

Vòng lặp phát triển không phải gõ lại `cargo run`:

```sh
make dev        # rebuild + restart mỗi khi file nguồn thay đổi
make dev-lint   # chạy clippy liên tục
```

`make dev` cần `cargo-watch` (`cargo install cargo-watch`). Mỗi lần restart app mất state: phải nhập lại master password, tab và phiên SSH đều đóng.

- `RUST_LOG=warn make dev` bật log (mặc định logger tắt, nên cảnh báo font monospace cũng bị nuốt).
- `F12` bật/tắt GPUI inspector (chỉ có ở bản debug).
- `GPUI_VIEW_RETENTION=0` tắt retained mode để so sánh hành vi khi nghi ngờ lỗi hiển thị.

Đừng chạy `make dev` cùng lúc với bản cài `~/.local/bin/termicrab`: cả hai đều mang `app_id` `termicrab`, dễ nhầm cửa sổ.

## Kiến trúc

```
src/
  main.rs                 khởi tạo tokio runtime + gpui-kit (gpui-fast); mở cửa sổ
  lib.rs                  host, ssh, terminal, editor, vault, ui
  vault/                  vault mã hoá (Argon2id + AES-256-GCM), CRUD host
  host.rs                 Host, AuthMethod
  ssh/
    session.rs            kết nối, xác thực, prompt host key, mở channel
    known_hosts.rs        TOFU + đối chiếu fingerprint
    pty.rs                PTY channel: request_pty/shell, write/recv/resize
    sftp.rs               SftpClient: list/stat, đọc dải song song, truyền file chia khối
  terminal/
    mod.rs                TerminalEngine (alacritty Term + VTE processor)
    keys.rs               keystroke/chuột → escape sequence
    palette.rs            ANSI 16/256/truecolor
    element.rs            GPUI Element vẽ lưới ô
  editor/
    document.rs           bộ đệm byte + LineIndex, nạp song song, tail
    highlighter.rs        trait LineHighlighter + trạng thái dòng
    log_highlighter.rs    tokenizer log
    search.rs             tìm kiếm regex trên bộ đệm
  ui/
    root.rs               unlock → workspace
    workspace.rs          vỏ app, session, tab, reconnect
    sidebar.rs            danh sách/tìm kiếm host
    host_dialog.rs        form thêm/sửa host + validate
    tabs.rs               thanh tab
    terminal_view.rs      view terminal + input/IME
    sftp_view.rs          trình duyệt SFTP + tiến độ truyền file
    editor_view.rs        khung xem file + search UI
```

Luồng bất đồng bộ: mọi công việc mạng chạy trong `tokio::spawn`, được một task `cx.spawn` của GPUI chờ rồi cập nhật lại entity trên main thread (`AsyncApp` không `Send`).

Tầng UI dùng `gpui-kit 0.12` (một dependency duy nhất, re-export `gpui`, `gpui-base` và `gpui-component`) với backend `gpui-fast` — bản fork Apache-2.0 đang thử nghiệm của GPUI. Không thêm `gpui`/`gpui-component` trực tiếp: trộn type của Kit với GPUI upstream sẽ lỗi biên dịch. `gpui-fast` dùng retained mode, nên mọi state đọc ngoài entity (ví dụ `Arc<FairMutex<Term>>` của terminal) phải đi kèm `cx.notify()`. Khi nghi ngờ lỗi hiển thị do retention, chạy lại với `GPUI_VIEW_RETENTION=0` để so sánh với hành vi upstream.

## Test

```sh
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
```

Integration test cần một sshd local trên `127.0.0.1:2222` (tự tạo host key, config, user tạm; dùng uid 1000) nên được đánh dấu `#[ignore]`:

```sh
cargo test --test ssh_integration -- --ignored
```

Các test bao phủ: kết nối/từ chối host key đổi, PTY shell + resize + byte thô, SFTP list/read theo dải/roundtrip 4 MB/huỷ truyền, tokenizer log, LineIndex, tail rotate/truncate, validation form và sắp xếp file.

### SSH Integration Lab (Docker Compose)

Lab SSH dùng OpenSSH thật trong Docker, chạy riêng 4 service trên `127.0.0.1` (xem [docker/ssh-lab/README.md](docker/ssh-lab/README.md)):

```sh
make ssh-lab-up           # sinh key test + build + đợi healthy
make ssh-lab-health       # kiểm tra đầy đủ hạ tầng
make ssh-lab-test         # cargo test --test ssh_lab -- --ignored
make ssh-lab-test-all     # cả ba lệnh trên
make ssh-lab-reset ARGS=--yes   # dừng + xoá key/fixture/.env của lab
```

Bộ test `tests/ssh_lab/` có 26 test `#[ignore]`, bao phủ password/pubkey, host key, exec, PTY, SFTP 8 MB, reconnect và hạ tầng bastion/internal. Khi lab không chạy, test in `SKIP` và vẫn pass; dùng `TERMICRAB_SSH_LAB_REQUIRE=1` để bắt fail trong CI. Port forwarding/SOCKS/jump host chỉ được kiểm tra ở mức hạ tầng bằng `healthcheck.sh` vì app chưa hỗ trợ.

**Lưu ý:** lab dùng `127.0.0.1:2222`, trùng với sshd tạm của `tests/ssh_integration.rs`. Không chạy hai bộ test này cùng lúc; đổi `LAB_PRIMARY_PORT` trong `docker/ssh-lab/.env` nếu cần chạy song song.

## Giới hạn hiện tại

- Chưa kiểm chứng bằng GUI: các tính năng mới được kiểm tra bằng unit/integration test và `cargo check`, chưa chạy thử đầy đủ giao diện đồ hoạ (bao gồm `vim`/`htop`/`tmux` trong terminal).
- Chỉ xác thực password + private key; chưa hỗ trợ keyboard-interactive/2FA, jump host, agent forwarding, port forwarding.
- Khung xem file chỉ đọc; chưa sửa/lưu file; mới có highlight cho log (chưa highlight ngôn ngữ lập trình).
- Chưa lọc dòng theo level, chưa collapse stack trace.
- Mật khẩu SSH/passphrase trong vault và khóa vault được `zeroize` khi đối tượng bị drop; bản sao trong ô nhập GPUI hay chuỗi `String` mà thư viện SSH giữ lại không nằm trong phạm vi đó.
- Bảng SFTP đã sắp xếp được theo tên/kích thước nhưng chưa hiển thị quyền (chỉ có icon loại file, tên, kích thước).
- macOS/Windows chưa được kiểm tra.

Không dùng crate nào từ cây `zed/` trong repo này. UI dùng `gpui-kit 0.12` với backend `gpui-fast` — fork Apache-2.0 của GPUI (đang thử nghiệm, ghim toolchain 1.100 trong `rust-toolchain.toml`). Bản GPUI trên crates.io (0.2.2) không còn được dùng.
