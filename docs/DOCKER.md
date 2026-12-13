# Brazap com Docker Compose

Este guia usa uma VPS **Linux**, Docker Engine com BuildKit e Docker Compose v2
ou superior. O contêiner executa o serviço sem interface gráfica. O desktop
fica no seu computador. Para instalação sem Docker, veja [systemd](SYSTEMD.md).

## 1. Preparar e iniciar

Na raiz do código do Brazap, na mesma revisão usada pelo desktop:

```sh
docker compose version
docker compose config --quiet
docker compose build
docker compose up -d
docker compose ps
docker compose logs --tail 50 brazap
```

A primeira compilação baixa dependências e compila Rust e C++. Em uma VPS
pequena, compile em outra máquina Linux da mesma arquitetura e transfira a
imagem com `docker save` / `docker load`. Para compilar sem transcrição,
defina `BRAZAP_FEATURES=media` no `.env` antes do build.

O Compose usa `network_mode: host` no Linux: o processo escuta somente em
`127.0.0.1` da VPS. Não há `ports:`. As portas 3790 (sincronização) e 3789
(MCP opcional) precisam estar livres. Aponte o proxy TLS no host para esses
endereços. Não publique o IPC nem exponha as portas internas no firewall.

O volume `profile` em `/data` contém sessão, histórico, mídias e autorizações.
O processo roda como UID/GID 10001. Use um volume persistente por conta e
mantenha o mesmo nome do projeto Compose ao atualizar. O Docker reinicia o
serviço após o boot com `unless-stopped`, desde que o daemon esteja habilitado.

### Experimentar com dados fictícios

Para validar a instalação antes de vincular uma conta, use um projeto separado
com o arquivo de demonstração (Compose 2.20.2+ e Docker Engine 25+):

```sh
demo() { docker compose -p brazap-demo -f compose.yaml -f compose.demo.yaml "$@"; }
demo up -d --build --wait
demo exec brazap brazap --demo --invite
demo logs --tail 50 brazap
demo down
```

O exemplo usa outro volume, MCP desligado e sincronização em `127.0.0.1:3791`.
Para testar a interface antes de `demo down`, direcione o proxy para essa porta
e abra `brazap --demo --connect wss://SEU_DOMINIO` no computador.

## 2. DNS e primeira conexão

Para usar só na rede privada, configure MagicDNS e HTTPS no Tailscale e,
na VPS, execute:

```sh
tailscale serve --bg http://127.0.0.1:3790
tailscale serve status
```

Para domínio público, configure [Caddy e HTTPS](SERVER.md#2-desktop-over-wss-private-or-public-dns).
Depois gere o convite **dentro do contêiner em execução**:

```sh
docker compose exec brazap brazap --invite
```

No desktop, escolha **Conectar ao servidor** ou **Configurações → Modo de
conexão → Servidor remoto**. Informe o domínio completo, aplique e cole o
código. O convite expira em cinco minutos e funciona uma vez. Se o servidor
ainda não estiver vinculado ao WhatsApp, escaneie o QR pelo celular.
Em **Configurações → Sincronizar dispositivos**, gere convites ou aprove
outros computadores. Para voltar ao perfil deste computador, selecione **Local**.

## 3. MCP opcional

O MCP começa desligado. Ative em **Configurações → MCP**. Para usar HTTPS
com o proxy do guia, crie `.env` ao lado do `compose.yaml`:

```dotenv
BRAZAP_MCP_ORIGIN=https://brazap.example.org
```

```sh
docker compose up -d --force-recreate
```

O endereço do agente será `https://brazap.example.org/mcp`. Configure as
rotas de OAuth e MCP no proxy: o comando Tailscale Serve da seção 2 encaminha
apenas o desktop. Para usar [túnel SSH](SERVER.md#ssh-tunnel-default-mcp-origin),
omita `BRAZAP_MCP_ORIGIN`. `BRAZAP_MCP=1` ou `0` força a opção em vez de
seguir a escolha do desktop. A autorização OAuth do agente é separada do
convite de administrador. Confira o código antes de aprovar.

## 4. Operação, backup e atualização

```sh
docker compose exec brazap brazap --diagnostics
docker compose exec brazap brazap --devices
docker compose restart brazap
docker compose stop brazap
docker compose start brazap
```

Para fazer backup consistente, pare o serviço e copie o volume pelo
contêiner parado. Guarde a cópia em local privado e criptografado:

```sh
umask 077
backup="$HOME/brazap-$(date +%Y%m%d-%H%M%S)"
mkdir -m 700 "$backup"
docker compose stop brazap
docker compose cp brazap:/data/. "$backup/"
docker compose start brazap
```

Para restaurar, use um volume vazio, com o serviço parado e a imagem já
compilada. Defina `backup` como o diretório da cópia. O comando abaixo
recusa um volume que já tenha um banco de dados:

```sh
docker compose stop brazap
docker compose run --rm --no-deps -T --entrypoint sh brazap -ec '
  test ! -e /data/brazap.db
  tar -C /data --no-same-owner -xf -
' < <(tar -C "$backup" --exclude=instance.json --exclude="*.lock" --exclude=logs --exclude=updates -cf - .)
```

Execute esse exemplo em Bash. Após confirmar a restauração, rode
`docker compose up -d`. O usuário do contêiner será o dono dos arquivos.
Nunca ligue duas cópias da mesma sessão. Para atualizar depois do backup:

```sh
docker compose build
docker compose up -d
docker compose ps
```

`docker compose down` mantém o volume. **`docker compose down -v` apaga os dados.**
O healthcheck consulta a lista de dispositivos pelo IPC e descarta a saída;
verifique o estado do WhatsApp
no desktop. Use `docker compose logs -f brazap` para diagnosticar falhas.
