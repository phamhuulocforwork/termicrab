# SSH Integration Testing Lab

Lab SSH dùng Docker Compose để kiểm thử `termicrab` bằng **OpenSSH thật** (9.7_p1 trên Alpine 3.20), không dùng mock. Lab chạy hoàn toàn trên `127.0.0.1`, dùng key và mật khẩu giả chỉ cho việc kiểm thử.

## 1. Phạm vi

Lab kiểm chứng các luồng mà client đang hỗ trợ:

- Xác thực bằng password và bằng private key.
- Từ chối/không tin tưởng host key lạ hoặc host key đổi; luồng xác nhận fingerprint qua `known_hosts`.
- Exec lệnh qua channel, shell PTY tương tác và resize.
- SFTP: liệt kê, đọc dải byte (file 8 MB), tạo/xoá/đổi tên, quyền bị từ chối, huỳnh truyền không để lại file tạm.
- Reconnect sau khi mất kết nối (đóng session, kill proxy TCP, restart container — tuỳ chọn).
- Hạ tầng mạng: primary → HTTP qua local forwarding, bastion → internal (ProxyJump), internal không thể truy cập trực tiếp từ host.

Các tính năng **chưa có trong app** (`port forwarding`, `SOCKS proxy`, `jump host`) không bị giả thành test. Chúng chỉ được xác minh ở mức hạ tầng bằng `scripts/healthcheck.sh`; Rust test tương ứng chỉ là tài liệu `Unsupported`. Xem mục 9.

## 2. Yêu cầu

- Docker 29.x và Docker Compose 5.x (đã kiểm tra); ảnh được pin bằng digest, không dùng `latest`.
- Các lệnh trên host: `ssh`, `ssh-keygen`, `sftp`, `curl`, `wget`, `nc`, `getent`, `python3`.
- Rust 1.85+ để chạy integration test (đã kiểm tra với 1.99.1).
- Không cần shellcheck để chạy lab. Không dùng network hoặc credential thật.

## 3. Kiến trúc

| Service | Vai trò | Mạng | Port trên host |
| --- | --- | --- | --- |
| `primary-ssh` | sshd chính: password + pubkey, shell, exec, SFTP, forwarding | `lab-edge`, `lab-dmz` | `127.0.0.1:2222` |
| `bastion` | sshd trung chuyển, cho phép forwarding | `lab-edge`, `lab-internal` | `127.0.0.1:2223` |
| `internal-ssh` | sshd bên trong, **không** publish, **không** forwarding | `lab-internal` (`internal: true`) | không có |
| `http-target` | nginx trả chuỗi `termicrab-ssh-lab-http-ok` | `lab-dmz`, `lab-internal` | không có |

`lab-internal` là bridge `internal: true`: không gateway, không publish. HTTP chỉ reachable từ primary/bastion/internal qua DNS của Docker.

Tài khoản (mật khẩu nằm trong `.env`, sinh từ `.env.example`):

| User | Đăng nhập | Dùng cho |
| --- | --- | --- |
| `testuser` | password + pubkey | shell, exec, forwarding |
| `sftpuser` | password + pubkey | SFTP, file mẫu 1 MB/8 MB |
| `restricteduser` | password + pubkey | bị `ForceCommand internal-sftp`, không shell/exec |
| `noauthuser` | không phương thức nào hợp lệ | kiểm tra đường từ chối xác thực |
| `jumpuser` | password + pubkey | chỉ có trên bastion |
| `internaluser` | password + pubkey | chỉ có trên internal, đi qua bastion |

Mọi user đều nhận `keys/client_ed25519.pub` làm `authorized_keys`. Key/host key riêng của lab được sinh local, mount read-only; sshd copy host key vào `/etc/ssh` với quyền `600` lúc khởi động.

## 4. Khởi động nhanh

Từ thư mục gốc repo:

```sh
make ssh-lab-up       # sinh key (nếu thiếu) + docker compose up -d --build + đợi 4 service healthy
make ssh-lab-health   # 11 kiểm tra end-to-end
make ssh-lab-test     # Rust integration test (bỏ qua nếu lab chưa sẵn)
```

Hoặc trực tiếp:

```sh
bash docker/ssh-lab/scripts/generate-keys.sh
docker compose -f docker/ssh-lab/compose.yaml up -d --build
bash docker/ssh-lab/scripts/healthcheck.sh
cargo test --test ssh_lab -- --ignored
```

Dừng/xoá:

```sh
make ssh-lab-down                 # compose down --remove-orphans, giữ key/fixture
make ssh-lab-reset ARGS=--yes     # down -v + xoá key, fixture, .env của lab
```

`initialize.sh` dùng vòng lặp `compose ps` với backoff để đợi 4 service `healthy` (tối đa 180 giây); không dùng `sleep` cố định làm điều kiện thành công.

## 5. Key, fixture và cấu hình

`scripts/generate-keys.sh` tạo trong `docker/ssh-lab/`:

- `keys/client_ed25519{,.pub}` — private key client (chmod 600, **không commit**).
- `keys/primary_host_key{,.pub}`, `keys/bastion_host_key{,.pub}`, `keys/internal_host_key{,.pub}` — host key riêng từng server.
- `.env` — copy từ `.env.example` nếu chưa có; chỉnh port/password tại đây.
- `fixtures/known_hosts` — 3 dòng: `[127.0.0.1]:2222`, `[127.0.0.1]:2223`, `internal-ssh`.
- `fixtures/known_hosts.bastion` — chỉ dòng bastion.

Dùng `--force` để sinh lại toàn bộ key (sẽ làm host key đổi, phải sinh lại fixture). Các file này bị ignore bởi `.gitignore` ở root và trong thư mục lab.

Thử SSH thủ công:

```sh
cd docker/ssh-lab
ssh -i keys/client_ed25519 -o StrictHostKeyChecking=yes \
    -o UserKnownHostsFile=fixtures/known_hosts \
    -p "${LAB_PRIMARY_PORT:-2222}" testuser@127.0.0.1 'echo OK'

ssh -i keys/client_ed25519 -o IdentitiesOnly=yes -o BatchMode=yes \
    -o StrictHostKeyChecking=yes -o UserKnownHostsFile=fixtures/known_hosts \
    -o "ProxyCommand=ssh -i keys/client_ed25519 -o IdentitiesOnly=yes -o BatchMode=yes \
      -o StrictHostKeyChecking=yes -o UserKnownHostsFile=fixtures/known_hosts \
      -W '[%h]:%p' -p 2223 jumpuser@127.0.0.1" \
    internaluser@internal-ssh 'echo JUMP_OK'
```

Lưu ý: `ssh -J` **không truyền** `-i`/`-o UserKnownHostsFile` sang tiến trình proxy, nên proxy child đọc `~/.ssh/known_hosts` và fail verification. Lab dùng `ProxyCommand` tường minh để giữ kiểm tra host key ở cả hai hop; không bao giờ dùng `StrictHostKeyChecking=no`.

## 6. Script và Makefile

| Lệnh | Tác dụng |
| --- | --- |
| `make ssh-lab-keys` | chỉ sinh key/fixture |
| `make ssh-lab-up` | `initialize.sh`: sinh key + build + đợi healthy |
| `make ssh-lab-down` | dừng container, giữ dữ liệu/key |
| `make ssh-lab-reset ARGS=--yes` | dừng + xoá volume + xoá key/fixture/.env |
| `make ssh-lab-ps` | trạng thái các service |
| `make ssh-lab-logs` | log Compose (follow) |
| `make ssh-lab-health` | smoke check 11 mục |
| `make ssh-lab-test` | `cargo test --test ssh_lab -- --ignored` |
| `make ssh-lab-test-all` | up → health → test |

`reset.sh` không làm gì phá hoại nếu thiếu `--yes`; khi có `--yes` chỉ xoá bên trong `docker/ssh-lab/` (kiểm tra path kết thúc `/docker/ssh-lab`).

## 7. Integration test Rust

Test nằm ở `tests/ssh_lab/main.rs` và các module cùng thư mục. Cargo chỉ nhận `tests/<dir>/main.rs`, nên chạy bằng tên target `ssh_lab`. Mọi test đều `#[ignore]` để không chạy trong `cargo test` thông thường.

```sh
cargo test --test ssh_lab -- --ignored                    # chạy tuần tự nếu muốn dễ đọc log
cargo test --test ssh_lab -- --ignored --test-threads=1 --nocapture
TERMICRAB_SSH_LAB_REQUIRE=1 cargo test --test ssh_lab -- --ignored   # CI: lab thiếu → fail
TERMICRAB_LAB_MUTATE=1 cargo test --test ssh_lab -- --ignored        # cho phép restart container
```

Hành vi khi lab chưa chạy: `Lab::acquire()` poll TCP/port trong 5 giây, kiểm tra key + fixture, rồi thật russh login `testuser`. Nếu chưa sẵn sàng, test in `SKIP: ...` và trả về thành công. Với `TERMICRAB_SSH_LAB_REQUIRE=1`, test panic thay vì skip — dùng cho CI.

Các module:

- `connection` — login pubkey/password, sai password bị từ chối, port không tồn tại.
- `authentication` — `noauthuser` bị từ chối, `restricteduser` không chạy được shell, bastion login.
- `host_verification` — fixture tin key thật; key đổi thì từ chối và không gửi prompt; key lạ được approve qua notice channel; không approve thì không kết nối.
- `exec_command` — stdout/stderr/mã thoát, output 1 MB, timeout không làm hỏng session.
- `interactive_shell` — mở PTY 80x24, resize 100x30, đọc `stty size`.
- `sftp` — file mẫu, đọc 8 MB theo 4 dải, roundtrip trong thư mục riêng, permission denied, huỷ truyền không để `.termicrab-partial`.
- `reconnection` — reconnect sau drop session, sau kill proxy TCP, sau restart primary (chỉ khi `TERMICRAB_LAB_MUTATE=1`).
- `lab_infra` — internal không publish và không resolve được từ host.
- `jump_host` — kiểm tra hạ tầng jump bằng OpenSSH; ghi rõ app chưa hỗ trợ jump host.
- `port_forwarding`, `socks_proxy` — chỉ doc comment `Unsupported`.

Test dùng thư mục SFTP riêng theo `uuid`, có timeout riêng và dọn bằng `Drop`. `src/ssh/session.rs` có thêm các hàm `connect_with_known_hosts*` để test truyền fixture riêng; hành vi mặc định của app không đổi.

**Trùng port:** `tests/ssh_integration.rs` (test cũ, tự dựng sshd tạm) cũng dùng `127.0.0.1:2222`. Không chạy hai bộ đó cùng lúc; nếu cần đổi port, sửa `LAB_PRIMARY_PORT` trong `docker/ssh-lab/.env`, sinh lại key và restart lab.

## 8. Khắc phục sự cố

- `compose ps` không ra `healthy`: xem `make ssh-lab-logs`. Kiểm tra port 2222/2223 không bị chiếm (`ss -ltnp`), key đã được sinh chưa.
- `Host key verification failed`: đảm bảo dùng `fixtures/known_hosts` (không phải `~/.ssh/known_hosts`) và không đổi port sau khi sinh fixture; chạy lại `generate-keys.sh` nếu cần.
- ProxyJump fail dù bastion login được: dùng `ProxyCommand` tường minh như mục 5; `-J` không kế thừa `-i`/`UserKnownHostsFile`.
- `check_known_hosts_path` trả `Changed` dù fingerprint khớp: khi đọc key từ file `.pub` bằng `PublicKey::from_openssh`, cần `key.set_comment("")` vì `russh` so sánh cả comment, trong khi host key từ server không có comment.
- Test báo `SKIP`: lab chưa chạy hoặc `.env`/key/fixture thiếu; chạy `make ssh-lab-up`. Dùng `TERMICRAB_SSH_LAB_REQUIRE=1` để biến skip thành fail.
- Lỗi build `ssh_lab` dù vừa sửa source (CLI/file cũ): xoá artifact stale bằng `cargo clean -p termicrab` hoặc `touch src/ssh/session.rs` rồi build lại.

## 9. Bảo mật và giới hạn

- Chỉ publish `127.0.0.1`; không `network_mode: host`, không `privileged`, không mount Docker socket.
- Ảnh được pin bằng digest; mật khẩu/key chỉ dùng cho test, không tái sử dụng ngoài lab, không commit private key.
- Host key verification luôn bật; không dùng `StrictHostKeyChecking=no`. Healthcheck dùng health check + polling thay vì sleep cố định; reset xoá có kiểm tra path và yêu cầu `--yes`.
- App hiện **chưa hỗ trợ** port forwarding, SOCKS proxy, jump host, keyboard-interactive/2FA, agent forwarding. Lab xác minh hạ tầng của forwarding/jump bằng OpenSSH, nhưng không có test API app cho các tính năng đó — đây là giới hạn cố ý, không phải kết quả "đã hỗ trợ".
- Chưa kiểm chứng GUI; reconnect tự động chưa có (hiện là nút Reconnect trên UI).
