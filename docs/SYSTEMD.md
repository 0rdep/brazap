# Brazap como serviço do systemd

Use uma distribuição Linux com systemd e uma conta dedicada sem privilégios.
O serviço de usuário inicia no boot e continua funcionando após sair do SSH.
Para Docker, siga [o guia do Compose](DOCKER.md) em vez de executar ambos.

## 1. Compilar e instalar

Na raiz do projeto, com o [toolchain e os pré-requisitos](DEVELOPMENT.md)
instalados, compile a versão sem interface gráfica. Em Debian/Ubuntu com
Rust instalado via rustup, prepare as dependências assim:

```sh
sudo apt-get update
sudo apt-get install -y build-essential cmake git libclang-dev pkg-config libsqlite3-dev nasm ca-certificates
rustup show active-toolchain
```

Compile e instale:

```sh
./scripts/cargo build --release --locked --no-default-features --features media,transcription
sudo install -m 755 target/release/brazap /usr/local/bin/brazap
```

Para omitir a transcrição, use `--features media`. O processo não precisa
de display, câmera ou microfone. Use o desktop da mesma revisão.

## 2. Ativar na conta do serviço

Entre por SSH como o usuário que deve manter o perfil. Execute os comandos
`systemctl --user` nessa sessão, sem `sudo`. Um administrador pode executar
`loginctl enable-linger NOME_DO_USUARIO` separadamente.

```sh
sudo loginctl enable-linger "$USER"
install -Dm644 packaging/linux/brazap-server.service ~/.config/systemd/user/brazap-server.service
mkdir -p ~/.config/systemd/user/brazap-server.service.d
cat > ~/.config/systemd/user/brazap-server.service.d/sync.conf <<'EOF'
[Service]
ExecStart=
ExecStart=/usr/local/bin/brazap --server --sync-port 3790
EOF
systemctl --user daemon-reload
systemctl --user enable --now brazap-server
systemctl --user status brazap-server
journalctl --user -u brazap-server -n 50
```

O `ExecStart=` vazio substitui o comando original. Para usar somente SSH,
omita o arquivo `sync.conf`. O perfil padrão no Linux é
`~/.local/share/brazap` (ou `$XDG_DATA_HOME/brazap`). Se mudar
`BRAZAP_DATA_DIR`, use o mesmo caminho absoluto no serviço e nos comandos
administrativos. A unidade tem reinício automático, `UMask=0077` e até 90 s
para encerrar depois de SIGTERM.

## 3. Conectar e autorizar

Configure [Tailscale ou o proxy HTTPS](SERVER.md#2-desktop-over-wss-private-or-public-dns).
As portas internas ficam em loopback. Gere um código como o usuário do serviço:

```sh
brazap --invite
```

No desktop, abra **Configurações → Modo de conexão → Servidor remoto** ou
**Conectar ao servidor** na tela inicial. Use o DNS completo do servidor,
aplique e informe o convite. O código vale uma vez por cinco minutos.
Faça a vinculação do WhatsApp pelo celular se necessário.

Para MCP com domínio, configure o proxy e acrescente em `[Service]` no
`sync.conf` a linha `Environment=BRAZAP_MCP_ORIGIN=https://brazap.example.org`.
Rode `systemctl --user daemon-reload` e `systemctl --user restart brazap-server`.
Ative o MCP no desktop e autorize o agente via OAuth. Para manter o MCP
privado por SSH, use a [unidade do túnel na máquina do agente](SERVER.md#ssh-tunnel-default-mcp-origin).

## 4. Administração

```sh
loginctl show-user "$USER" -p Linger
systemctl --user is-enabled brazap-server
brazap --diagnostics
brazap --devices
journalctl --user -u brazap-server -f
```

Para backup, pare a unidade e copie o perfil inteiro, incluindo os arquivos
SQLite auxiliares. Guarde o arquivo criptografado: contém as chaves da sessão.

```sh
umask 077
profile="${BRAZAP_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/brazap}"
systemctl --user stop brazap-server
tar -C "$profile" --exclude=instance.json --exclude='*.lock' --exclude=logs \
  -czf "$HOME/brazap-$(date +%Y%m%d-%H%M%S).tar.gz" .
systemctl --user start brazap-server
```

Para restaurar em uma instalação vazia, defina `profile` como no exemplo
acima e `backup` como o caminho do arquivo `.tar.gz`:

```sh
systemctl --user stop brazap-server
mkdir -p -m 700 "$profile"
if [ -z "$(ls -A "$profile")" ]; then
  tar -C "$profile" -xzf "$backup" && systemctl --user start brazap-server
else
  echo "O diretório do perfil precisa estar vazio."
fi
```

Para atualizar, compile a nova versão, faça backup, pare a unidade, substitua
`/usr/local/bin/brazap` e inicie novamente. Para desativar o serviço sem
remover os dados, use `systemctl --user disable --now brazap-server`.
