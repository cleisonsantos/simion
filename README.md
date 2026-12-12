<p align="center">
  <img src="assets/branding/simion-256.png" width="128" alt="Logo do Simion">
</p>

# Simion

[![Build & Release](https://github.com/cleisonsantos/simion/actions/workflows/release.yml/badge.svg)](https://github.com/cleisonsantos/simion/actions/workflows/release.yml)
[![Release](https://img.shields.io/github/v/release/cleisonsantos/simion?sort=semver)](https://github.com/cleisonsantos/simion/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-0f836b.svg)](LICENSE)

**Um caderno de blocos local, leve e bonito — um clone do Notion feito em Rust.**

Simion é um aplicativo desktop de anotações com a sensação de edição do Notion, mas
sem Electron, sem webview, sem conta e sem nuvem. Tudo vive em um único arquivo SQLite
no seu computador.

![Simion no tema claro](docs/screenshot-light.png)

## Baixar e instalar

As builds são geradas pelo **GitHub Actions** a cada release:

| Plataforma | Arquivo | Instalação |
| --- | --- | --- |
| **Windows** | `Simion-Setup-<versão>-x64.msi` | **duplo clique** — é o instalador |
| Windows portátil | `simion_<versão>_windows_x64.zip` | extraia e rode `simion.exe` |
| Linux (qualquer distro) | `Simion-<versão>-x86_64.AppImage` | `chmod +x` e execute |
| Debian / Ubuntu | `simion_<versão>_amd64.deb` | `sudo apt install ./simion_<versão>_amd64.deb` |
| Fedora / RHEL / openSUSE | `simion-<versão>-1.x86_64.rpm` | `sudo dnf install ./simion-<versão>-1.x86_64.rpm` |
| Linux portátil | `simion_<versão>_linux_x86_64.tar.xz` | extraia e rode **`./install.sh` de dentro da pasta** (`--help` para opções) |
| Arch / CachyOS / Manjaro | `Simion-<versão>-x86_64.AppImage` ou o `.tar.xz` portátil | **não** use `.deb`/`.rpm` |
| macOS (Intel + Apple Silicon) | `Simion-<versão>-universal.dmg` | abra e arraste para *Applications* |

> **No Windows não existe `setup.exe`: o instalador é o `.msi`.** Duplo clique nele e o
> Simion aparece no Menu Iniciar, na Área de Trabalho e em *Configurações → Apps*
> (onde também se desinstala). O `.zip` é a alternativa portátil, para rodar sem instalar.

> **No Linux, o instalador vive dentro do tarball:** não existe `install.sh` solto na
> release. Extraia o `.tar.xz` e rode `./install.sh` dali (`--uninstall` remove); veja o
> `INSTALL.md` do pacote.

Os arquivos ficam em [**Releases**](https://github.com/cleisonsantos/simion/releases).

- As builds **não são assinadas** (não há certificado comercial). No Windows o
  SmartScreen pode pedir confirmação; no macOS use **botão direito → Abrir** ou
  `xattr -dr com.apple.quarantine /Applications/Simion.app`.
- Quem instala o MSI por cima de uma versão antiga pode continuar vendo o **atalho
  antigo sem ícone** por causa do cache de ícones do Explorer (o instalador novo está
  correto — o CI valida `Icon Id` e `System.AppUserModel.ID` no pacote). Resolve com
  `ie4uinit.exe -show` (ou reiniciar o Explorer); em instalação limpa não acontece.
- O AppImage e os pacotes usam o OpenGL + X11/Wayland do sistema, como qualquer app
  desktop nativo. Em distros sem FUSE2, rode o AppImage com
  `--appimage-extract-and-run`.
- As builds Linux são feitas no Ubuntu 22.04 e exigem **glibc 2.35+**
  (Debian 12+, Ubuntu 22.04+, Fedora 37+). Para distros mais antigas, compile do código.
- `simion --version` mostra a versão. Ao abrir normalmente, o terminal fica silencioso:
  o Simion é um app GUI e a janela é a saída. Se nada aparecer, confira se você está
  em uma sessão gráfica (`DISPLAY`/`WAYLAND_DISPLAY`).

## Atualizações

Ao iniciar, o Simion consulta o [GitHub Releases](https://github.com/cleisonsantos/simion/releases)
se a última checagem tiver mais de 24 horas. Quando encontra uma versão mais nova, baixa
o instalador adequado em segundo plano e mostra uma faixa discreta no topo do editor:

- **AppImage e `.tar.xz` portátil:** o novo binário é copiado para o mesmo diretório e o
  app reinicia com **Reiniciar e atualizar**.
- **`.deb`, `.rpm`, `.msi` e `.dmg`:** o instalador do sistema é aberto; conclua a
  instalação pela interface dele. O Simion nunca pede `sudo` nem instala sozinho.
- **Depois** esconde a faixa sem apagar o download já feito.

Nada das suas anotações é enviado. As únicas conexões são `GET` em `api.github.com`
e no endereço do release em `github.com`/`objects.githubusercontent.com`; o arquivo
baixado fica em uma pasta temporária do sistema.

A checagem automática pode ser desativada com a variável de ambiente
`SIMION_NO_UPDATE_CHECK=1` (ou gravando `auto_update_check` = `0` na tabela
`settings` do banco). A checagem manual continua disponível pelo rodapé da barra
lateral e pela linha de comando:

```bash
simion --check-update   # 0 = atualizado, 1 = há versão nova, 2 = erro
simion --update         # baixa e aplica a atualização, se houver
```

## O que já funciona

- **Editor de blocos** no estilo Notion: parágrafo, título 1/2/3, lista com marcadores,
  lista numerada, lista de tarefas, citação, destaque (callout), bloco de código e divisor.
- **Formatação inline em Markdown de verdade**: negrito, itálico, riscado, código e links.
  Os marcadores ficam escondidos enquanto você lê e aparecem suavemente quando o cursor
  está dentro do trecho — dá para editar o Markdown sem perder a leitura limpa.
- **Atalhos de Markdown ao digitar**: `# `, `## `, `### `, `- `, `1. `, `[] `, `> `,
  ` ``` ` e `---` transformam o bloco na hora.
- **Colar Markdown** de qualquer lugar: um documento inteiro vira títulos, listas,
  tarefas, citações, código e divisores. Também dá para importar arquivos `.md`
  arrastando para a janela.
- **Imagens**: cole uma imagem do clipboard com `Ctrl+V` ou arraste um arquivo
  PNG/JPEG/GIF/WebP para a janela — o bloco de imagem é criado na hora. O menu do
  bloco tem **Copiar imagem (PNG)**, **Substituir imagem** e **Abrir em tamanho real**.
- **Menu `/`** com busca por comandos (aceita `h1`, `todo`, `código`…), navegação por
  teclado e prévia da sintaxe.
- **Menu de bloco**: transformar, duplicar, copiar, mover e excluir, pelo botão `⋮⋮`
  que aparece na margem esquerda. O botão `+` insere um bloco logo abaixo.
- **Seleção de vários blocos**: `Shift+↑/↓` seleciona blocos; `Ctrl+A` seleciona o
  bloco e, de novo, a nota inteira; arrastar seleciona texto entre blocos e `Esc` sai
  da seleção. `Ctrl+Shift+↑/↓` move o bloco mantendo o foco, `Ctrl+D` duplica e
  `Ctrl+Home/End` vai ao início/fim da nota.
- **Páginas hierárquicas** na barra lateral, com favoritos, ícone/emoji, renomear,
  duplicar, mover para a Lixeira (com as subpáginas e mediante confirmação), exportar
  e copiar Markdown. Reordene e aninhe arrastando; pelo teclado, `Alt+↑/↓` move entre
  irmãs, `Alt+Shift+↑` aninha sob a irmã anterior e `Alt+Shift+↓` sobe para o nível do
  pai.
- **Lixeira** no rodapé da barra lateral. Restaure páginas com suas subpáginas
  ou exclua tudo dessa subárvore de vez, com confirmação.
- **Datas de edição** no cabeçalho da nota, alternando entre tempo relativo e
  data/hora com um clique. A barra lateral pode ser ordenada por editadas recentemente.
- **Busca local** (`Ctrl+K`) em títulos e conteúdo, com trechos destacados e
  **insensível a acentos** (`citacao` encontra `citação`). `Alt+R` liga expressão
  regular, `Alt+C` diferencia maiúsculas/minúsculas e `Alt+W` busca palavra inteira;
  as opções ficam salvas e o resultado abre no trecho encontrado.
- **Verificação ortográfica**: motor Hunspell em Rust puro com dicionário **pt-BR**
  embutido. Os erros ficam sublinhados, o clique direito mostra sugestões e permite
  adicionar a palavra ao dicionário; dá para ligar/desligar nas Configurações.
- **Histórico de versões** por nota: as alterações são registradas em versões (até
  100) e, após 60 s sem editar, uma revisão automática é gravada. A tela mostra lista,
  prévia, diff contra a versão atual e **Restaurar versão**.
- **Desfazer/refazer** com agrupamento de digitação (um `Ctrl+Z` desfaz uma rajada,
  não uma letra por vez).
- **Salvamento automático** (600 ms de inatividade), ao trocar de página, ao fechar e
  ao mudar o ícone. Nada de botão “salvar”.
- **Status bar e layout**: contagem de palavras, estado de salvamento e o caminho do
  banco no tooltip; a barra lateral é redimensionável.
- **Configurações** (`Ctrl+,`): tema claro/escuro, zoom, mostrar/ocultar barra lateral,
  barra de formatação fixa, ortografia e checagem automática de atualizações. A seção
  **Sobre** mostra versão, SO/arquitetura, datas da nota e o caminho do banco, com
  **Copiar caminho** e **Abrir pasta**.
- **Importação/exportação**: exporta `.md` para `~/Documentos/Simion/` e importa `.md`
  por arrastar-e-soltar. Copiar a página ou um trecho selecionado coloca HTML + Markdown
  no clipboard, então o conteúdo cola formatado em outros apps.
- **Tudo local**: um único binário, um único arquivo de dados. A única exceção é a
  checagem opcional de atualizações, que só faz `GET` no GitHub Releases.

![Simion no tema escuro](docs/screenshot-dark.png)

## Atalhos

A lista abaixo inclui todos os atalhos do app em `Ctrl+/`, mais alguns extras de
edição; na barra lateral, `Alt+↑/↓` move páginas, no editor move blocos.

**Essencial**

| Atalho | Ação |
| --- | --- |
| `Ctrl+K` | Buscar em todas as páginas |
| `Alt+R` | Busca: expressão regular |
| `Alt+C` | Busca: diferenciar maiúsculas/minúsculas |
| `Alt+W` | Busca: palavra inteira |
| `Ctrl+N` | Nova subpágina |
| `Ctrl+S` | Salvar agora |
| `Ctrl+\` | Mostrar/ocultar barra lateral |
| `Ctrl+/` | Lista de atalhos |
| `Ctrl+,` | Configurações |

**Edição**

| Atalho | Ação |
| --- | --- |
| `Ctrl+Z` | Desfazer |
| `Ctrl+Shift+Z` | Refazer |
| `Ctrl+Y` | Refazer |
| `Ctrl+B` | Negrito |
| `Ctrl+I` | Itálico |
| `Ctrl+E` | Código inline |
| `Ctrl+Shift+S` | Riscado |
| `Ctrl+Shift+K` | Inserir link |
| `Ctrl+V` | Colar texto, Markdown ou imagem |
| `Ctrl+Shift+V` | Colar sem formatar |
| `Ctrl+A` | Selecionar o bloco; de novo, a nota inteira |
| `Ctrl+D` | Duplicar bloco |
| `Ctrl+Shift+↑/↓` | Mover bloco mantendo o foco |
| `Shift+Enter` | Quebra de linha dentro do bloco |
| `Home` / `End` | Início/fim da linha |
| `Ctrl+Home` / `Ctrl+End` | Início/fim da nota |
| `Ctrl+Shift+Home/End` | Selecionar até o início/fim da nota |
| `Esc` | Sair da seleção de blocos |

**Blocos**

| Atalho | Ação |
| --- | --- |
| `/` | Menu de comandos |
| Botão direito | Menu do bloco |
| `Shift+↑/↓` | Selecionar blocos |
| Arrastar | Selecionar texto entre blocos |
| `Tab` | Aumentar recuo (indenta dentro do código) |
| `Shift+Tab` | Diminuir recuo |
| `Alt+↑/↓` | Mover bloco |
| `Ctrl+Alt+1/2/3` | Transformar em título 1/2/3 |
| `Ctrl+Alt+0` | Voltar a texto |
| `Enter` | Dividir o bloco |
| `Backspace` no início | Juntar com o bloco anterior / dedent |
| `Delete` no fim | Juntar o próximo bloco |

**Páginas**

| Atalho | Ação |
| --- | --- |
| `Alt+↑/↓` | Mover entre irmãs |
| `Alt+Shift+↑` | Aninhar sob a irmã anterior |
| `Alt+Shift+↓` | Mover para o nível do pai |

**Navegação**

| Atalho | Ação |
| --- | --- |
| `←/→` | Entre blocos nas pontas do texto |
| `↑/↓` | Linhas visuais e blocos |
| `PgUp` / `PgDn` | Rolar a página |
| `Ctrl+Shift+M` | Ver o Markdown da página |
| `Ctrl+=` / `Ctrl+-` | Aumentar / diminuir o zoom |
| `Ctrl+0` | Zoom padrão |

## Rodando

Pré-requisitos: **Rust 1.95+** (edition 2024), um compilador C (o SQLite é compilado
junto) e os drivers gráficos da plataforma (OpenGL + X11 ou Wayland).

```bash
cargo run --release
# ou, para conferir a instalação:
./target/release/simion --version
```

O Simion é um app GUI: executar `simion` pelo terminal não imprime nada, apenas abre a
janela. O `--version` existe justamente para dar uma saída de terminal.

Para gerar o binário final:

```bash
cargo build --release
# o executável fica em target/release/simion
```

Em Debian/Ubuntu, as dependências de sistema típicas são:

```bash
sudo apt install build-essential pkg-config \
  libxkbcommon-dev libwayland-dev libx11-dev libxi-dev \
  libxrandr-dev libxcursor-dev libxinerama-dev \
  libgl1-mesa-dev libegl1-mesa-dev libgles2-mesa-dev
```

O app também roda em macOS e Windows (eframe/winit/glow); a interface foi desenhada
para teclado e mouse, sem exigir nada específico de plataforma.

### Onde ficam as anotações

| Sistema | Caminho |
| --- | --- |
| Linux | `~/.local/share/simion/simion.db` (ou `$XDG_DATA_HOME/simion/simion.db`) |
| macOS | `~/Library/Application Support/Simion/simion.db` |
| Windows | `%APPDATA%\Simion\simion.db` |

Para usar uma pasta diferente (testes, pendrive, backup):

```bash
SIMION_DATA_DIR=/caminho/para/dados cargo run --release
```

O SQLite é aberto em modo **WAL**. Backups seguros podem ser feitos com a página
aberta: copie `simion.db`, `simion.db-wal` e `simion.db-shm`, ou use o botão de
exportar Markdown. O app cria duas páginas de boas-vindas no primeiro uso.

## Como foi feito

O Simion não usa HTML nem motor de browser. A interface é desenhada com **egui/eframe**
(immediate mode) e o texto é composto por um *layouter* próprio, que entende Markdown
inline e desenha cada trecho com a fonte e o estilo corretos. O resultado é um binário
pequeno, sem runtime JavaScript e com resposta imediata.

```
src/
  main.rs       Entrada do app (eframe/glow)
  app.rs        Estado, ações, atalhos, salvamento e frame principal
  editor.rs     Editor de blocos, layouter inline, gutter (+/⋮⋮), virtualização
  markdown.rs   Parser inline, Markdown ⇄ blocos, serialização e atalhos
  store.rs      SQLite (schema, CRUD, busca, seed, export)
  sidebar.rs    Árvore de páginas, favoritos, rodapé
  search.rs     Overlay de busca
  overlays.rs   Menus, emoji, modais, toasts e drag-and-drop
  ui.rs         Botões, linhas de menu, dicas de teclado
  icons.rs      Ícones vetoriais desenhados à mão
  icon.rs       Ícone da janela gerado em runtime
  theme.rs      Paleta, tipografia e estilo do egui
  model.rs      Páginas, blocos e tipos
  images.rs     Codificação e decodificação das imagens coladas e arrastadas
  spell.rs      Verificação ortográfica offline (Hunspell com pt-BR embutido)
  syntax.rs     Linguagens e coloração de sintaxe dos blocos de código
  text.rs       Datas, plurais, bytes e diff de linhas do histórico
  updater.rs    Checagem, download e instalação de atualizações
  emoji_data.rs Catálogo de emojis com busca, categorias e recentes
packaging/      .desktop, nfpm (deb/rpm), AppImage, DMG e instalador portátil
.github/        workflow de build e release para Linux, Windows e macOS
build.rs        ícone e metadados do .exe no Windows
assets/branding/ Logo (SVG, PNG, ICO)
```

Decisões que valem a pena conhecer:

- **Markdown é a fonte da verdade.** Cada bloco guarda o texto com seus marcadores
  (`**forte**`, `` `código` ``). O layouter esconde os marcadores, mas mantém os
  índices de caractere, então seleção, cursor e atalhos continuam exatos.
- **SQLite local** com `fold()` registrado em Rust para busca sem acentos. Sem FTS,
  sem serviço, sem dependência extra.
- **Virtualização** de páginas longas: só os blocos visíveis (mais uma margem) são
  construídos, usando alturas medidas e estimativas. A matemática do scroll é feita
  em coordenadas de conteúdo — detalhe que evita a página “sumir” ao chegar ao fim.
- **Histórico agrupado** por tempo (checkpoints a cada ~0,9 s de digitação), com
  snapshots forçados em operações estruturais.
- **Sem nuvem**: as anotações nunca saem do computador; o único acesso de rede é o
  updater opcional que consulta o GitHub Releases.
- **Binário enxuto**: cerca de 25 MB no release, sem Electron, sem webview e sem
  runtime JavaScript.

### Testes

```bash
cargo test
```

A suíte cobre o parser inline (inclusive marcadores aninhados e links), ida-e-volta
Markdown ⇄ blocos, atalhos, conversão char/byte, CRUD do SQLite, exclusão em cascata,
busca sem acentos, verificação ortográfica, imagens e histórico de versões. São mais
de 270 testes.

O binário de release também foi aberto com o **MCP do REA** (ferramenta de engenharia
reversa), que o identificou como `format=elf`, `kind=executable`, `architecture=x86_64`
e registrou o SHA-256 do artefato. O provedor Ghidra ficou disponível na sessão para
análise mais profunda. O updater usa `ureq` (com TLS) somente para o GitHub Releases;
links externos do editor continuam sendo abertos pelo navegador do sistema.

### Builds e distribuição

Cada tag `v*` dispara o workflow `.github/workflows/release.yml`, que roda em runners
nativos e publica os artefatos no GitHub Releases:

- **Linux:** `.deb` e `.rpm` via [nfpm](https://nfpm.goreleaser.com/), AppImage via
  `appimagetool`, e `.tar.xz` com um `install.sh` que instala em `~/.local`.
- **Windows:** MSI via WiX/cargo-wix e `.zip` portátil. O `.exe` recebe o ícone e os
  metadados via `build.rs` + `winresource`.
- **macOS:** binário universal (arm64 + x86_64) em um `.app` assinado ad-hoc, DMG e ZIP.

Os binários não são assinados com certificado comercial nem notarizados; isso é
documentado na seção de downloads.

## Limitações conhecidas

O objetivo é ser um caderno local excelente, não uma cópia 1:1 do Notion. Limitações
atuais:

- sem tabelas, blocos toggle, embeds ou bancos de dados;
- sem colaboração, comentários ou sincronização;
- o histórico é por nota e limitado às 100 versões mais recentes; não há histórico
  global do caderno;
- verificação ortográfica só em português do Brasil (dicionário embutido);
- ícones de página usam a fonte de emoji embutida (sem ícones monocromáticos);
- exportação só em Markdown (sem PDF, DOCX ou HTML).

Essas escolhas mantêm o app pequeno e o código auditável.

## Licença

Código sob [MIT](LICENSE). As fontes incluídas em `assets/fonts/` têm suas próprias
licenças:

- Inter — SIL Open Font License (`OFL-Inter.txt`)
- JetBrains Mono — Apache 2.0 (`LICENSE-JetBrainsMono.txt`, `LICENSE-Apache-2.0.txt`)
- Noto Emoji — SIL Open Font License (`OFL-NotoEmoji.txt`)
- emoji-icon-font — MIT (`MIT-emoji-icon-font.txt`)

Feito com [egui/eframe](https://github.com/emilk/egui), [rusqlite](https://github.com/rusqlite/rusqlite)
e SQLite.
