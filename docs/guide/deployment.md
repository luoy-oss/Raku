# 部署

> 需要 Rust 1.85+（项目使用 edition 2024）。

## 本地部署

### Windows

```bash
cargo build --release
target/release/luo9_bot.exe
```

### Linux

```bash
cargo build --release
./target/release/luo9_bot
```

部署后可在 WebUI 右上角点「更新」直接检查并下载新版本二进制（x86_64 Windows/Linux），无需重新拉仓库编译；
更新会暂存到当前程序同目录并在重启后生效，失败时保留旧程序。

## systemd 服务（Linux）

创建 `/etc/systemd/system/luo9-bot.service`：

```ini
[Unit]
Description=luo9_bot QQ Bot
After=network.target

[Service]
Type=simple
User=luo9
WorkingDirectory=/opt/luo9_bot
Environment=LUO9_CONFIG=/opt/luo9_bot/config/default.toml
ExecStart=/opt/luo9_bot/target/release/luo9_bot
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable luo9-bot
sudo systemctl start luo9-bot
sudo journalctl -u luo9-bot -f  # 查看日志
```

示例把仓库放在 `/opt/luo9_bot`，工作目录就是仓库根目录，配置默认读 `config/default.toml`、插件目录是 `plugins/`；`LUO9_CONFIG` 可以显式指定配置文件路径。

## Docker 部署

### Dockerfile

```dockerfile
FROM rust:1.85-bookworm AS builder
WORKDIR /app
COPY . .
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y ca-certificates libssl3 && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/luo9_bot .
COPY --from=builder /app/config ./config
RUN cp config/example.toml config/default.toml && mkdir -p plugins
CMD ["./luo9_bot"]
```

仓库根目录就是构建上下文，二进制在 `target/release/luo9_bot`，配置目录是 `config/`；仓库不跟踪 `plugins/`，镜像里先建一个空目录。默认构建只包含原生插件运行时，需要 `.py` / `.jar` / `.js` 插件时把构建命令换成 `cargo build --release --features "python-plugin,java-plugin,quickjs-plugin"`，并在运行镜像里补上对应的 Python / JVM 依赖。建议在仓库根目录放一个 `.dockerignore`，至少排除 `target/` 和 `.git/`，避免把本地构建产物打进构建上下文。

### docker-compose.yml

```yaml
services:
  luo9-bot:
    build: .
    container_name: luo9-bot
    restart: unless-stopped
    ports:
      - "7000:7000"    # NapCat 反向 WS 接收端口（napcat.ws_client_port）
      - "27080:27080"  # WebUI（webui.port）
    volumes:
      - ./config:/app/config
      - ./plugins:/app/plugins
```

Compose 把容器的 7000（NapCat 反向 WS）和 27080（WebUI）映射到宿主机。容器里的 `ws_client_host` 要监听 `0.0.0.0`（`config/example.toml` 已是如此）；`ws_server_port = 3000` 是宿主主动连接 NapCat API 的出站端口，不需要映射，`ws_server_host` 要填容器能访问到的 NapCat 地址（NapCat 在宿主机时可用 `host.docker.internal`，或让服务使用 `network_mode: host`）。运行前在仓库根目录准备好 `config/default.toml`（从 `config/example.toml` 复制并填好 NapCat 信息）和 `plugins/` 目录。

## 反向代理（Nginx）

```nginx
server {
    listen 443 ssl;
    server_name bot.example.com;

    ssl_certificate /path/to/cert.pem;
    ssl_certificate_key /path/to/key.pem;

    location / {
        proxy_pass http://127.0.0.1:27080;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
    }
}
```

## 安全建议

1. **防火墙**：仅开放必要端口
2. **HTTPS**：生产环境务必启用
3. **Token**：设置强随机 token
4. **备份**：定期备份 `config/` 和 `plugins/` 目录