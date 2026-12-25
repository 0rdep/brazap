# Desempenho e uso de recursos no Linux

Comparação de 14 de dezembro de 2026 entre a base `586fe54` da dev e `866e7e4`,
incluindo a atualização de dependências. O ganho acima de 100× apareceu na
consulta do estado da conexão com um arquivo grande. As demais operações
tiveram ganhos diferentes. Estes dados não estimam uma aceleração geral.

## Medições

Ubuntu 24.04.5 x86-64, Linux 6.8.0-139, Ryzen 7 5800H, 16 CPUs lógicas,
31 GiB de RAM, Rust 1.99.1, perfil dev com otimização 1. O Brazap usa
SQLite 3.53.2. O Python 3.12.3 com SQLite 3.45.1 preparou os dados e
leu as estatísticas. Todos os perfis eram demos isoladas com MCP desativado.

### Consultas locais

Adicionei 2.000 grupos com 100 mensagens de texto cada à demo, uma associação
telefone/LID e um bloqueio. As mensagens sintéticas repetem a mesma frase com
`design` e `no`. A busca tem como escopo o grupo original Brazap Design, que
é pequeno em relação à conta. Cada executável leu uma cópia da mesma base.

| Operação | Antes | Depois | Razão antes/depois |
| --- | ---: | ---: | ---: |
| `get_status` | 32,184 ms | 0,138 ms | 233,2× |
| Busca `zx`, vazia | 153,462 ms | 4,493 ms | 34,2× |
| Busca `no`, 100 resultados | 156,499 ms | 7,317 ms | 21,4× |
| Busca `design`, 100 resultados | 165,729 ms | 7,608 ms | 21,8× |
| Busca `uncommon`, vazia | 153,453 ms | 4,509 ms | 34,0× |
| Consulta periódica `brazap/desktop` | 3,125 ms | 3,232 ms | 0,97× |
| `brazap/snapshot` completo | 53,184 ms | 45,167 ms | 1,18× |

Mediana de 11 chamadas após duas de aquecimento. O relógio inclui abrir a
conexão TCP de loopback, enviar a requisição autenticada e ler a resposta.
A decodificação pelo cliente fica fora do tempo. `brazap/call` usa o mesmo
serviço dos comandos MCP. Não houve conexão HTTP ao MCP.

- `get_status` lê a fase e o aviso da conexão sem montar a interface toda.
  A economia depende do tamanho da conta.
- A busca compartilha identidades por requisição e limita as prévias aos
  endereços do chat selecionado. Uma sondagem de até 401 ocorrências escolhe
  o índice de texto para resultados esparsos. Para termos curtos ou frequentes
  dentro de um chat, a consulta percorre a linha do tempo de cada endereço e
  combina as páginas. Se o termo é frequente na conta e raro em uma conversa
  muito longa, essa conversa ainda pode ser percorrida por inteiro.
- A interface cria conjuntos de endereços sob demanda para filtrar resultados.
  Isso troca buscas lineares repetidas por memória temporária durante a pesquisa.

### Janela em repouso e comunicação local

Xvfb em 1280 × 800, Mesa Lavapipe com quatro threads, grupo de texto Team 120
aberto e janela visível. Após seis segundos de aquecimento, o script acompanha
o processo inteiro por 32 segundos, incluindo o serviço embutido. A janela
permanece parada durante duas atualizações periódicas completas.

| Medida | Antes | Depois | Redução |
| --- | ---: | ---: | ---: |
| Tempo de CPU em 32 s | 2,86 s | 0,18 s | 93,7% |
| Memória residente mediana | 264,4 MiB | 221,6 MiB | 16,2% |
| Leituras lógicas (`rchar`) | 552.788.730 B | 24.494.660 B | 95,6% |

O tempo de CPU soma os campos de usuário e sistema de `/proc/PID/stat`.
A memória é a mediana de 32 amostras de `VmRSS`, uma por segundo. O campo
`rchar` de `/proc/PID/io` conta leituras lógicas, inclusive em cache. Não mede
tráfego de rede ou bytes lidos fisicamente do disco. Uma janela em repouso
com renderização por software não representa chamadas, rolagem ou uma GPU real.

Antes, cada ciclo visível pedia uma confirmação de presença (231 B) e um
snapshot (864.359 B). Com um serviço local em processo separado, um ciclo
sem alterações dentro da janela de reúso pede apenas a confirmação com a
revisão (244 B). São tamanhos de requisição mais resposta, sem cabeçalhos TCP.
Um snapshot completo via IPC continua em 864.359 B. O serviço embutido entrega
o snapshot diretamente em Rust quando necessário.

A janela compara a revisão de 700 em 700 ms. Um serviço antigo, sem revisão
na confirmação, mantém a leitura completa. A seleção, o foco e as atualizações
explícitas invalidam o reúso. Durante conexão, digitação ou chamadas ativas,
a leitura continua na frequência original. A atualização após 15 segundos
no próximo ciclo cobre mudanças dependentes do relógio ou sem sinalização.
A janela minimizada verifica a revisão aproximadamente a cada 3,5 segundos.

### Ponte remota

Uma sessão demo de `--server` e `--bridge` usou o protocolo 2 via entrada
e saída padrão. A lista de 500 status recebeu um novo item no topo, deslocando
os demais. O tamanho inclui o cabeçalho e o conteúdo comprimido com zlib.

| Resposta | Antes | Depois |
| --- | ---: | ---: |
| Sincronização inicial | 22.313 B | 22.318 B |
| Atualização com deslocamento | 20.757 B | 2.322 B |
| Linhas reaproveitadas | 0 | 499 |

A chave agora inclui o remetente e o ID da mensagem dentro do status.
A igualdade da linha completa continua obrigatória. O delta encolheu 88,8%
e a lista reconstruída teve o mesmo resumo SHA-256 nas duas versões.
A marcação de visualizações também usa o par remetente/ID no SQLite.
Não se mediram latência de internet, SSH, TLS, mídia real ou a rede do WhatsApp.

### Armazenamento e avatares

Cada versão criou sua própria demo com 172 mensagens. As somas são em bytes.

| Objeto | Antes | Depois |
| --- | ---: | ---: |
| JSON em `payload` | 108.791 | 62.791 |
| Protobuf em `encoded` | 30.616 | 30.616 |
| Envelope em `metadata` | 344 | 344 |
| Páginas de `brazap_messages` em `dbstat` | 167.936 | 122.880 |

O JSON ficou 42,3% menor e a tabela ocupou 26,8% menos páginas, excluindo
índices e outras tabelas. O ganho vale para novas gravações dessa amostra.
Não há migração em massa nem redução automática do arquivo existente.
Cada gravação decodifica a projeção compactada e a compara com a mensagem,
um custo adicional de CPU na escrita. Se houver diferença, grava o JSON completo.
O formato externo, o protobuf e o envelope ficam intactos.

Na seleção de avatares, comparei em Python a consulta de `Service::warm_avatars`
e as leituras de `Archive::cached_asset` de `586fe54` com
[`avatar_targets.sql`](../queries/avatar_targets.sql). No mesmo perfil, os
2.007 candidatos geraram os mesmos 107 pares elegíveis de endereço e grupo.
A seleção anterior retornou 58.982.400 B de BLOBs ao cliente SQLite. A atual
retornou zero bytes de imagens. As medianas foram 33,07 e 17,92 ms, com duas
rodadas de aquecimento e 11 cronometradas. O recorte termina antes do download.
Depois dessa medição, a consulta deixou de escolher fotos guardadas que apenas
expiraram: elas aparecem na hora e são atualizadas quando pedidas na tela. Seguem
na seleção as fotos ausentes, as invalidadas (`expires_at=0`) e as entradas
"sem foto" expiradas. A expiração é avaliada no começo da seleção. Uma entrada
"sem foto" que expira enquanto a lista é processada pode aguardar o próximo ciclo.

## Reprodução manual

Use os [pré-requisitos de compilação](DEVELOPMENT.md#requirements), Python 3
com SQLite FTS5, JSON e `dbstat`, e uma sessão gráfica Linux para a parte
opcional de interface. Execute na raiz do projeto. O bloco abaixo extrai a
base em outro diretório e preserva os binários antes de cada recompilação.

```bash
set -e
work="$(mktemp -d)"
mkdir "$work/base"
git archive 586fe54 | tar -x -C "$work/base"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=1
export CARGO_PROFILE_DEV_INCREMENTAL=false
build_brazap_pair() {
    ./scripts/cargo build --locked --no-default-features
    cp target/debug/brazap "$work/$1"
    ./scripts/cargo build --locked
    cp target/debug/brazap "$work/$1-ui"
}
(cd "$work/base" && build_brazap_pair before)
build_brazap_pair after
LP_NUM_THREADS=4 python3 -u scripts/measure-resources.py --keep "$work/data" \
    "$work/before" "$work/after" --desktop "$work/before-ui" "$work/after-ui"
```

O script cria apenas perfis novos com `--demo`, `--data-dir` e
`BRAZAP_DATA_DIR`. Para medir apenas o serviço, omita `--desktop` e seus dois
argumentos. Sem `--keep`, os perfis temporários são removidos no fim. Para
repetir a parte gráfica, use uma tela Xvfb livre de 1280 × 800 × 24,
selecione o driver Vulkan Lavapipe em `VK_DRIVER_FILES` e mantenha o
ponteiro parado. Os valores variam com o ambiente e os horários dos dados
da demo. Compare os hashes das respostas entre binários na mesma execução.

Para reproduzir a seleção de avatares, copie `seed-0` para outro diretório
descartável e acrescente as linhas abaixo ao respectivo `brazap.db`.

```sql
WITH RECURSIVE q(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM q WHERE n<2000)
INSERT INTO brazap_chats
SELECT 1,printf('50000%06d@s.whatsapp.net',n),'Fake','',0,0 FROM q;
INSERT INTO brazap_assets
SELECT 1,'avatar:'||jid,'image/png',CASE WHEN rowid%10!=0 THEN zeroblob(32768) END,
       1,CASE WHEN rowid%20=1 THEN 0 ELSE 2000000000 END
FROM brazap_chats WHERE jid LIKE '50000%';
```

Use a conta 1 e o instante 1800000000 para as duas consultas. Na versão
anterior, para cada alvo, leia `mime,data,expires_at`, some o comprimento de
`data` e descarte entradas com validade posterior ao instante escolhido.
Na consulta nova, o filtro já está no SQL. Ordene os pares retornados antes
de comparar os resultados.

## Compatibilidade e limites

- As respostas de busca, `get_status` e snapshot tiveram hashes iguais entre
  versões. A confirmação de presença ganhou o campo `revision`. Também comparei
  buscas globais, aspas, acentos, emoji, duas páginas em 5.000 mensagens
  divididas entre telefone e LID, bloqueio de conversa e status com o mesmo
  ID atribuído a outro remetente. A base compactada abriu na versão anterior.
- As capturas da conversa em repouso coincidiram pixel a pixel. A interface
  nova abriu e filtrou grupos com o serviço antigo. Com o serviço novo em
  outro processo, abrir uma segunda instância ativou a conversa solicitada.
  `PRAGMA quick_check` retornou `ok` nos perfis medidos.
- Uma abertura exploratória de uma conversa com áudio iniciou o download do
  modelo local de transcrição. Essa execução foi excluída. As medições da
  janela usaram cópias novas e um grupo de texto. Não houve uso de conta real
  ou envio de mensagens.
- O levantamento com `./scripts/cargo update --dry-run --verbose` levou a
  34 atualizações de versão no lockfile, entre elas Diesel 2.4.1, Tokio
  1.54.2, serde_json 1.0.157 e rustls 0.23.49. A atualização do rustls gera
  avisos de API obsoleta no cliente TLS e no transporte da biblioteca.
  O provedor TLS permanece o mesmo.
- Os patches locais não se aplicaram diretamente às referências consultadas
  de Rune (`ad3a07a8`) e whatsapp-rust (`f793a899`). Permaneceram os pins
  `698d8f1e` e `b84f2af3`, os patches e as versões exatas de transcribe.cpp
  0.4.1. As duas compilações com `--locked` e a formatação foram verificadas
  no Linux. Windows, macOS, builds de release e sincronização com uma conta
  real ficaram fora da medição.
