# Instalação do Brazap por agentes

Use este fluxo em Linux com systemd de usuário e Python 3.9 ou superior.
A conta que executa o comando será dona do perfil do WhatsApp. Use a sessão
dessa conta, com acesso a `systemctl --user`. Para Docker, siga o
[guia do Compose](DOCKER.md).

## 1. Preparar o executável

Use um binário Linux compatível com o desktop e que ofereça
`brazap --install-service --help`. Para compilar nesta revisão, siga os
[pré-requisitos do systemd](SYSTEMD.md#1-compilar-e-instalar) e execute na raiz:

```sh
./scripts/cargo build --release --locked --no-default-features --features media,transcription
install -Dm755 target/release/brazap ~/.local/bin/brazap
```

Instale em um caminho permanente antes de executar o assistente. A unidade
usa o caminho absoluto do binário. Em uma máquina que já tem Brazap,
inspecione `systemctl --user cat brazap-server` antes de substituir qualquer
arquivo. Preserve o perfil, a unidade, os overrides e os proxies existentes.
Para atualizações, siga a [administração do serviço](SYSTEMD.md#4-administração).

## 2. Descobrir a rede e escolher a rota

```sh
~/.local/bin/brazap --install-service --headless --dry-run
```

Leia o JSON. `tailscale` informa o nome DNS se o nó está ativo e anuncia um
domínio para certificados. `access` indica o modo sugerido. `sync` e `mcp`
são os endereços planejados. `mcp: null` indica que a instalação seguirá a
preferência salva, desligada em perfis novos. Se `conflicts` tiver itens,
resolva a divergência antes de aplicar. Em uma unidade personalizada use o
[procedimento manual](SYSTEMD.md#acesso-ao-mcp). O modo de simulação não
cria arquivos, não inicia o serviço e não testa permissões de publicação.

| Pedido do usuário | Argumentos |
| --- | --- |
| Apenas SSH, sem proxy de sincronização | `--access ssh` |
| Tailscale obrigatório | `--access tailscale` |
| Preferir Tailscale e aceitar SSH quando indisponível | `--access auto` |
| LAN com proxy interno já configurado | `--access lan --origin https://brazap.intra.example.org` |
| Acesso público explicitamente solicitado, com proxy configurado | `--access public --origin https://brazap.example.org` |

Adicione `--mcp` somente quando o usuário solicitar MCP. O argumento força
`BRAZAP_MCP=1` na unidade e prevalece sobre a preferência do desktop.
Em LAN e público, configure antes o [proxy e as regras de acesso](SERVER.md#https-with-oauth).
O modo automático escolhe apenas entre Tailscale e SSH. A detecção exige
Tailscale ativo, MagicDNS e HTTPS. O usuário precisa poder executar Serve.

## 3. Aplicar e verificar

Exemplo para Tailscale com MCP autorizado. Use os mesmos argumentos nas duas
etapas, removendo apenas `--dry-run` para aplicar.

```sh
~/.local/bin/brazap --install-service --headless --access tailscale --mcp --dry-run
~/.local/bin/brazap --install-service --headless --access tailscale --mcp
systemctl --user is-enabled brazap-server
systemctl --user is-active brazap-server
tailscale serve status
```

Exija código de saída zero e `installed: true` na aplicação. Se `linger` for
`false`, habilite `loginctl enable-linger "$USER"` com permissão administrativa
para iniciar no boot e continuar após logout. Confirme com
`loginctl show-user "$USER" -p Linger`.

No Tailscale, a porta HTTPS 8443 encaminha a sincronização para
`127.0.0.1:3790` e a 9443 encaminha o MCP opcional para `127.0.0.1:3789`.
Confira o [issuer e o resource do OAuth](SERVER.md#verify-the-address)
a partir da máquina do agente. Um erro de Serve exige verificar permissões,
portas e certificados antes de repetir o comando.

Entregue ao usuário os endereços e o estado do serviço. Para vincular o
desktop, o dono executa `brazap --invite` em terminal privado, digita o
convite no desktop e vincula o WhatsApp pelo celular. Mantenha convites,
QRs, tokens e chaves fora dos logs e do chat. A autorização OAuth do agente
é separada. Não envie mensagens reais para validar a instalação.
