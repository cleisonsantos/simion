# Dicionário Hunspell de português do Brasil

Os arquivos são do VERO (Verificador Ortográfico Livre), versão 3.2, de
Raimundo Santos Moura © 2006–2013. O cabeçalho de `pt_BR.aff` traz a data
**outubro de 2013**. Os arquivos foram fornecidos ao worktree em
**1º de dezembro de 2026**.

O cabeçalho de `pt_BR.aff` autoriza redistribuição e modificação sob os
termos da **GNU Lesser General Public License, versão 3 (LGPLv3)** e da
**Mozilla Public License (MPL)**. O cabeçalho não informa a versão da MPL.
O `pt_BR.dic` inicia com a contagem de entradas, sem um aviso de licença
próprio.

A origem informada é a pasta
[`pt_BR` do repositório LibreOffice/dictionaries](https://github.com/LibreOffice/dictionaries/tree/master/pt_BR).
O commit upstream não acompanha a cópia local. Os hashes identificam os
bytes exatos usados nesta versão.

| Arquivo | Origem | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| `pt_BR.aff` | [LibreOffice/dictionaries](https://raw.githubusercontent.com/LibreOffice/dictionaries/master/pt_BR/pt_BR.aff) | 979.792 | `21d8ad2a769a60e17e2b5ea4ef11d4d593a58b9e2a82d642ef82d6a4c5523865` |
| `pt_BR.dic` | [LibreOffice/dictionaries](https://raw.githubusercontent.com/LibreOffice/dictionaries/master/pt_BR/pt_BR.dic) | 4.477.695 | `a38bfb26b68ece2834e79fe83e48d5792652970ace12db89d1b9674bf9933183` |

O Simion inclui os dois arquivos UTF-8 via `include_str!` e carrega o
dicionário na primeira chamada a `Spell::new()`.
