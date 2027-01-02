# rxls

[English](README.md) | **한국어**

**오래된 형식부터 최신 형식까지 다루는 하나의 Rust 네이티브 스프레드시트
툴킷.**

XLS, XLSX, XLSB, ODS를 하나의 타입 모델로 읽습니다. XLSX를 새로 만들고,
수정하지 않은 패키지 파트는 그대로 보존하면서 XLSX/XLSM을 편집합니다.

[![Crates.io](https://img.shields.io/crates/v/rxls.svg)](https://crates.io/crates/rxls)
[![Docs.rs](https://docs.rs/rxls/badge.svg)](https://docs.rs/rxls)
[![PyPI](https://img.shields.io/pypi/v/rxls-py.svg)](https://pypi.org/project/rxls-py/)
[![npm](https://img.shields.io/npm/v/@rxls/node.svg)](https://www.npmjs.com/package/@rxls/node)
[![Live viewer](https://img.shields.io/badge/live-viewer-176b3a.svg)](https://hyunjojung.github.io/rxls/)
[![CI](https://github.com/HyunjoJung/rxls/actions/workflows/ci.yml/badge.svg)](https://github.com/HyunjoJung/rxls/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![MSRV](https://img.shields.io/badge/MSRV-1.88-orange.svg)

업무에서는 서로 다른 시기와 프로그램에서 만들어진 엑셀 문서를 한꺼번에
마주하게 됩니다. `rxls`는 JVM이나 Apache POI, Office 설치, 별도 프로세스 없이
이 파일들을 Rust 프로그램 안에서 처리합니다. 잘못되거나 지원하지 않는 입력은
panic 대신 처리 범위가 제한된 타입 오류로 반환합니다.

```sh
cargo add rxls@0.3.1 --features full
```

기여하고 싶다면 [첫 기여용 이슈](https://github.com/HyunjoJung/rxls/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22)와
[시작 가이드(English)](CONTRIBUTING.md#your-first-contribution)를 확인해 보세요.

## rxls를 쓰는 이유

- **하나의 읽기 모델.** `Workbook::open` 한 번으로 XLS, XLSX, XLSB, ODS를
  판별하고 같은 `Cell`, 시트, 범위, 메타데이터, 내보내기 API로 다룹니다.
- **Rust 네이티브.** BIFF 형식과 오래된 한국어 cp949 통합문서도 Java 런타임,
  Office 자동화, 보조 실행 파일 없이 프로세스 안에서 읽습니다.
- **보존을 전제로 한 편집.** `Spreadsheet`는 지원하는 XLSX/XLSM 구조만
  수정하고, VBA를 포함한 나머지 선언된 패키지 파트는 바이트 단위로 보존합니다.

## 형식 지원

| 형식 | 읽기 | 새로 만들기 | 원본 보존 편집 | 공개 표시 값 검증 |
|---|:---:|:---:|:---:|---|
| `.xls` (BIFF2–8) | 지원 | 미지원 | 미지원 | 416/416, `xlrd` 비교 |
| `.xlsx` | 지원 | 서식 포함 XLSX | 지원 | 387/387, `openpyxl` 비교 |
| `.xlsm` | 지원 | 미지원 | VBA를 보존하며 지원 | OOXML 결과에 포함 |
| `.xlsb` | 지원 | 미지원 | 미지원 | 18/18, `pyxlsb` 비교 |
| `.ods` | 지원 | 미지원 | 미지원 | 14/14, 범위를 제한한 ODF XML 비교 |

네 가지 형식을 모두 읽으려면 `features = ["full"]`을 사용합니다. XLS 리더는
항상 포함되고 XLSX/XLSM은 기본 기능으로 활성화됩니다. 형식, 메타데이터,
Cargo 기능, CLI, 내보내기, WASM, 로컬 MCP의 정확한 범위는
[Compatibility 문서](docs/compatibility.md)에서 확인할 수 있습니다. (English)

### 공통 읽기 인터페이스

원본 형식에 따라 파서는 달라지지만 애플리케이션이 사용하는 모델은 같습니다.

| 필요한 작업 | API |
|---|---|
| 검색 가능한 텍스트 | `extract_text`, `Workbook::to_text` |
| 타입 셀과 좌표 | `Sheet::cell`, `cells`, `dimensions` |
| 직사각형 데이터 | `worksheet_range`, 행 보기, 상대·절대 used cell |
| 통합문서 구조 | 시트 표시 상태, 이름, 속성, 표, 틀, 인쇄 설정 |
| 문서 기능 | 가능한 형식의 수식, 링크, 메모, 유효성 검사, 차트, 이미지 |
| 타입 데이터 수집 | 선택적 `serde` 행과 `chrono` 날짜·시간 변환 |

리더는 날짜, 시간, 백분율, 사용자 지정 표시를 위한 숫자 서식 메타데이터를
유지합니다. 수식 셀은 복구할 수 있는 원문과 문서를 만든 프로그램이 저장한 캐시
값을 함께 보존합니다. 코드페이지 선언이 없거나 잘못된 레거시 문서는
`Workbook::open_with_codepage`로 디코딩 방식을 지정할 수 있습니다.

## 빠른 시작

[첫 파일 작업 안내(English)](docs/first-success.md)에서 Rust, CLI, Python, Node.js, 브라우저, MCP별 시작 경로를 확인할 수 있습니다.

### XLS, XLSX, XLSB, ODS 읽기

```rust
let bytes = std::fs::read("book.xls")?;

// 검색과 인덱싱에 사용할 일반 텍스트
let text = rxls::extract_text(&bytes)?;
println!("{text}");

// 구조를 유지한 타입 셀
let workbook = rxls::Workbook::open(&bytes)?;
for sheet in &workbook.sheets {
    for (_row, _col, cell) in sheet.cells() {
        match cell {
            rxls::Cell::Text(value) => println!("{value}"),
            rxls::Cell::Number(value) => println!("{value}"),
            _ => {}
        }
    }
}
```

`Workbook::open`은 확장자가 아니라 파일 바이트의 컨테이너를 판별합니다. 해당
Cargo 기능이 켜져 있으면 네 가지 읽기 형식에 같은 호출을 사용합니다.

소스 체크아웃에서는 입력 파일 없이 [타입 행 예제](examples/typed_rows.rs)를 실행할 수 있습니다.
`serde` 기능이 필요하며 `xlsx`는 기본으로 켜져 있습니다.

```sh
cargo +1.88.0 run --locked --features serde --example typed_rows
```

### 서식이 있는 XLSX 만들기

`Workbook::to_xlsx_checked`는 `Workbook::open`으로 읽은 모델을 포함해 공통
모델로 새 XLSX 패키지를 생성합니다. 기존 XLSX/XLSM 템플릿의 스타일, 테마,
열 레코드를 유지하며 지원 범위 안에서 편집할 때는 `Spreadsheet`를 사용합니다.

```rust
use rxls::{CellStyle, HAlign, Workbook};

let mut workbook = Workbook::new();
let sheet = workbook.add_sheet("운영 보고서");
let header = CellStyle::new()
    .bold()
    .fill([0xDD, 0xEB, 0xF7])
    .align(HAlign::Center)
    .wrap();

sheet.write_styled(0, 0, "항목", &header);
sheet.write_styled(0, 1, "금액", &header);
sheet.write_url(1, 0, "https://example.com/report", "7월 운영 현황");
sheet.write_styled(1, 1, 150_000_000.0, &CellStyle::new().num_fmt("₩#,##0"));
sheet.set_col_width(0, 42.0);
sheet.freeze_panes(1, 0);
sheet.autofilter(0, 0, 1, 1);

std::fs::write("report.xlsx", workbook.to_xlsx())?;
```

### 기존 XLSX 또는 XLSM 편집

```rust
use rxls::{Cell, Spreadsheet};

let bytes = std::fs::read("book.xlsx")?;
let mut spreadsheet = Spreadsheet::open(&bytes)?;
spreadsheet.set_cell_value(
    "Data",
    0,
    0,
    Cell::Text("rxls에서 수정".into()),
)?;
std::fs::write("book-edited.xlsx", spreadsheet.save()?)?;
```

XLSM도 입력과 출력 확장자를 XLSM으로 유지하면 같은 흐름으로 VBA 프로젝트를
보존합니다. 불완전하거나 패키지 메타데이터가 손실된 OOXML 파일은 읽을 수
있더라도 보존 계약을 지킬 수 없는 편집은 거절합니다.

### Python (`rxls-py`)

[PyPI](https://pypi.org/project/rxls-py/)에 배포된 `cp39-abi3` 휠은 Rust
툴체인, JVM, Office 설치 없이 바로 설치됩니다(Python 3.9+, `manylinux_2_28`
x86_64/aarch64, macOS arm64/x86_64, Windows x64). 배포 패키지 이름은 `rxls-py`,
import 이름은 `rxls`입니다.

```sh
pip install rxls-py
```

```python
import rxls

# 서식이 있는 .xlsx 통합문서 만들기
wb = rxls.create_workbook()
header = rxls.Format(bold=True, color="#FFFFFF", fill="#1F4E78", align="center")
sheet = wb.add_sheet("Summary")
sheet.write(0, 0, "Item", format=header)
sheet.write(0, 1, "Amount", format=header)
sheet.write(1, 0, "Hardware")
sheet.write(1, 1, 1250.5, format=rxls.Format(num_fmt="#,##0.00"))
wb.save_xlsx("report.xlsx")

# 읽기(.xls, .xlsx, .xlsm, .xlsb, .ods) 및 CSV / Markdown 내보내기
opened = rxls.open_path("report.xlsx")
print(opened.format, opened.sheet_names())
print(opened.to_csv(0))
print(opened.to_markdown(0))

# 원자적 롤백을 지원하는 원본 보존 .xlsx / .xlsm 편집
sp = rxls.open_editable_path("report.xlsx")
with sp.transaction():
    sp.set_cell("Summary", 1, 1, 1500.0)
sp.save_to("report-edited.xlsx")
```

`OpenOptions` 리소스 한도, 지연 `WorkbookReader` 스트리밍, `RxlsError` 코드,
소스 휠 빌드는 [Python 바인딩 가이드(English)](bindings/python/README.md)를
참고하세요.

### Node.js (`@rxls/node`)와 브라우저 (`rxls-wasm`)

Node.js 20+(CommonJS, ESM, TypeScript)에서는
[npm](https://www.npmjs.com/package/@rxls/node)에 배포된 네이티브 애드온을
설치할 수 있습니다. Linux(`linux-x64-gnu`, `linux-arm64-gnu`),
macOS(`darwin-x64`, `darwin-arm64`), Windows(`win32-x64-msvc`)용 미리 빌드된
`@rxls/node-*` 플랫폼 패키지가 함께 제공됩니다.

```sh
npm install @rxls/node
```

```js
import { createWorkbook, Format, openEditablePath, openPath } from "@rxls/node";

// 서식이 있는 .xlsx 통합문서 만들기
const wb = createWorkbook();
const header = new Format({ bold: true, color: "#FFFFFF", fill: "#1F4E78", align: "center" });
const sheet = wb.addSheet("Summary");
sheet.write(0, 0, "Item", header);
sheet.write(0, 1, "Amount", header);
sheet.write(1, 0, "Hardware");
sheet.write(1, 1, 1250.5, new Format({ numFmt: "#,##0.00" }));
await wb.saveXlsx("report.xlsx");

// 읽기(.xls, .xlsx, .xlsm, .xlsb, .ods) 및 CSV / Markdown 내보내기
const opened = await openPath("report.xlsx");
console.log(opened.format, opened.sheetNames());
console.log(await opened.toCsv({ sheet: 0 }));
console.log(await opened.toMarkdown({ sheet: 0 }));

// 원자적 롤백을 지원하는 원본 보존 .xlsx / .xlsm 편집
const sp = await openEditablePath("report.xlsx");
await sp.transaction((tx) => {
  tx.setCell("Summary", 1, 1, 1500.0);
});
await sp.saveTo("report-edited.xlsx");
```

무거운 작업은 libuv 스레드풀에서 비동기로 실행되며, 입력 크기가 제한된 `*Sync`
메서드도 함께 제공합니다. `OpenOptions`, `WorkbookReader` 스트리밍,
`RxlsError`, 소스 빌드는
[Node.js 바인딩 가이드(English)](bindings/node/README.md)를 참고하세요.

브라우저 및 WebAssembly 환경에서는 별도로 배포되는 읽기 전용 WASM 패키지
[`rxls-wasm`](https://www.npmjs.com/package/rxls-wasm)
([WASM 패키지 가이드(English)](bindings/wasm/npm/README.md))를 사용하세요.

## 원본 보존 편집

패키지 구조를 보존하는 편집 범위는 읽기 범위보다 의도적으로 좁습니다.
XLSX/XLSM의 셀·수식·범위, 문서와 시트 메타데이터, 시트 추가·이름 변경·삭제,
레이아웃과 틀, 인쇄 영역, 병합, 레거시 메모, 하이퍼링크, 정확한 범위의 데이터
유효성 검사, 기존 표의 마지막 행 조정을 지원합니다.

모든 변경은 패키지를 수정하기 전에 편집 가능 여부부터 확인합니다.
`Spreadsheet::transaction`은 복제본에 일괄 변경을 적용한 뒤 직렬화까지
성공했을 때만 반영합니다. 실패하면 통합문서, 원본 패키지 바이트,
`edited_parts()`가 모두 이전 상태로 남습니다.

행이나 열의 삽입·삭제는 지원하지 않으며, 안전하지 않은 구조적 의존성을 추측해
복구하지 않습니다. 전체 계약은
[Preservation and editing](docs/preservation.md)에 정리했습니다. (English)

## 검증

<!-- public-corpus-summary:ko:start -->
**공개 코퍼스(2026-08-22):** 916개 파일 중 870개를 열었고 46개는 예상된
거절이었습니다. 예상 밖 실패는 0건, 예상 밖 수용은 0건입니다. 표시 값 검증은
비교 가능한 `.xls` 416개, `.xlsx`/`.xlsm` 387개, `.xlsb` 18개,
`.ods` 14개에서 평균 일치율 또는 재현율 100.000%를 기록했습니다.
<!-- public-corpus-summary:ko:end -->

| 릴리스 | 테스트 | 배포 |
|---|---|---|
| `0.1.3` · MIT · MSRV 1.85 | 릴리스와 같은 소스에서 all-target/all-feature 테스트 1,092개 | [crates.io](https://crates.io/crates/rxls/0.1.3) · [docs.rs](https://docs.rs/rxls/0.1.3/rxls/) · [GitHub Release](https://github.com/HyunjoJung/rxls/releases/tag/v0.1.3) |

모든 수치는 공개되어 있고 재현 가능한 픽스처와 코퍼스에서 나옵니다. Oracle
버전, input manifest 해시, 예상 거절 분류, 전체 재현 명령, 릴리스 provenance,
별도로 관리되는 렌더링 증거는
[Validation and reproducibility](docs/validation.md)에 있습니다. (English)

## 데모와 아키텍처

### 브라우저 뷰어

[rxls 라이브 뷰어](https://hyunjojung.github.io/rxls/)에서는 별도 설치 없이 XLS,
XLSX, XLSM, XLSB, ODS 파일을 확인할 수 있습니다. 선택한 파일은 업로드하지 않고
브라우저의 처리 범위가 제한된 WebAssembly worker 안에서 처리합니다. 프로젝트가
직접 만든 샘플, 시트·페이지 보기, 확대·축소, SVG/PNG 내보내기를 제공합니다.
보존 조건을 충족하는 XLSX/XLSM에서는 타입이 있는 셀 값, 수식, 문서 속성을
편집하고 실행 취소·다시 실행한 뒤 새 통합문서로 내려받을 수 있습니다. 이때
VBA를 포함한 손대지 않은 패키지 파트는 그대로 보존합니다. XLS, XLSB, ODS는
명시적으로 읽기 전용입니다.

소스 워크스페이스에서는 별도 버전으로 관리되는 읽기 전용
[VS Code 사용자 편집기(English)](extensions/vscode/README.md)도 빌드합니다.
같은 로컬 worker를 사용해 XLS, XLSX, XLSM, XLSB, ODS의 시트·페이지 보기,
확대·축소, 파일 변경 시 재로드, SVG/PNG 내보내기를 제공합니다. 워크북 바이트는
extension host와 webview worker 밖으로 나가지 않으며 telemetry나 외부 네트워크
클라이언트가 없습니다.

VS Code에서는
[Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=HyunjoJung.rxls-spreadsheet-preview),
VSCodium 같은 호환 클라이언트에서는
[Open VSX Registry](https://open-vsx.org/extension/HyunjoJung/rxls-spreadsheet-preview)에서
rxls Spreadsheet Preview 0.1.0을 설치할 수 있습니다.
[GitHub 릴리스](https://github.com/HyunjoJung/rxls/releases/tag/vscode-v0.1.0)는
바이트 단위 검증을 위한 기준 배포본입니다. 검증된 VSIX와 대응하는 SHA-256 파일,
정확한 소스 커밋, 크로스 플랫폼 CI 근거를 함께 제공합니다.

### 편집기 임베드 (개발용)

현재 소스에서 비공개 [편집기 임베드 패키지(English)](packages/editor-embed/README.md)를
빌드해 애플리케이션에 스프레드시트 편집기를 넣을 수 있습니다. 각 iframe은
통합문서·입력 초안·변경 기록·worker를 독립적으로 관리합니다. 부모 API가 반환한
XLSX/XLSM 복사본은 호스트 애플리케이션에서 저장합니다.

### 시연 영상

| 한국어 시연 | 영어 시연 |
|---|---|
| [![rxls 0.1.3 한국어 실제 시연](.github/assets/rxls-demo-thumbnail.png)](https://youtu.be/IzmFd_ARh1A) | [![rxls 0.1.3 English live demo](.github/assets/rxls-demo-thumbnail-en.png)](https://youtu.be/Z7tNhqMdCVU) |
| [2분 54초 한국어 시연 보기](https://youtu.be/IzmFd_ARh1A) | [2분 53초 영어 시연 보기](https://youtu.be/Z7tNhqMdCVU) |

영상에서는 실제 `v0.1.3` CLI로 BIFF5/cp949 통합문서와 네 가지 읽기 형식을
처리합니다. 이어서 서식이 적용된 XLSX 보고서를 만들고 Excel 16에서 확인한 뒤
`openpyxl 3.1.5`로 다시 엽니다.

![rxls 아키텍처: 신뢰할 수 없는 바이트가 처리 범위가 제한된 형식 파서와 하나의 타입 모델을 거쳐 공개 인터페이스로 전달됨](.github/assets/rxls-architecture.png)

형식별 파싱 결과는 하나의 타입 통합문서 모델로 모입니다. 라이브러리, CLI,
내보내기, 진단, 편집, WASM, 로컬 MCP 인터페이스가 이 모델을 함께 사용합니다. 구현
경계는 [Format internals](docs/format-internals.md)를 참고하십시오. (English)

## 문서

| 문서 | 내용 |
|---|---|
| [Compatibility](docs/compatibility.md) | 형식, Cargo 기능, 메타데이터, 내보내기, CLI, WASM, MCP, VS Code 지원 범위 |
| [Preservation and editing](docs/preservation.md) | XLSX/XLSM 편집 가능 여부, atomicity, 보존 파트, 명시적 비지원 범위 |
| [Validation and reproducibility](docs/validation.md) | 공개 코퍼스, oracle, 릴리스 증거, 재현 명령 |
| [Format internals](docs/format-internals.md) | BIFF, 코드페이지, OOXML/ODS 파싱, 입력 한도와 실패 동작 |
| [Formula support](docs/formulas.md) | 캐시된 수식, 결정론적 평가, 타입 fallback 사유 |
| [Python 바인딩](bindings/python/README.md) | 배포된 `rxls-py`(`import rxls`) 휠, 읽기·내보내기·저작·원본 보존 편집 |
| [Node.js 네이티브 바인딩](bindings/node/README.md) | 배포된 `@rxls/node` 네이티브 애드온, 비동기·동기 API, 플랫폼별 패키지, 편집 |
| [WASM 바인딩](bindings/wasm/npm/README.md) | 배포된 `rxls-wasm` 브라우저·WebAssembly 읽기 전용 패키지 |

위 상세 문서는 영문 단일 원본입니다. Rust API 문서는
[docs.rs](https://docs.rs/rxls), 릴리스별 변경 내용은
[CHANGELOG.md](CHANGELOG.md)에서 확인할 수 있습니다.

## 기능과 현재 상태

| Cargo 기능 | 기본값 | 제공 범위 |
|---|:---:|---|
| `cli` | 예 | `rxls` 바이너리 |
| `xlsx` | 예 | XLSX/XLSM 읽기, XLSX 생성, 패키지 보존 편집 |
| `xlsb` | 아니요 | XLSB 리더와 XLSX 패키지 지원 |
| `ods` | 아니요 | ODS 리더 |
| `serde` | 아니요 | 타입 기반 행 역직렬화 |
| `chrono` | 아니요 | 날짜·시간과 duration 변환 |
| `full` | 아니요 | 모든 라이브러리 형식·타입 데이터 기능, `cli` 제외 |

### 내장 인터페이스

- **리더 메타데이터:** 형식에서 제공하는 이름, 문서 속성, 시트 표시 상태,
  하이퍼링크, 메모, 유효성 검사, 표, 틀, 필터, 인쇄 설정, 차트, 이미지를 공통
  타입 접근자로 확인합니다.
- **XLSX 생성:** 글꼴, 채우기, 테두리, 숫자 서식, 정렬, 병합, 틀, 필터,
  페이지 설정, 보호, 유효성 검사, 조건부 서식, 이미지, 차트, 스파크라인, 표,
  서식 있는 문자열, 메모를 지원합니다.
- **수식 처리:** 원문과 캐시 값을 보존합니다. 처리 범위가 제한된 평가기는
  문서화된 결정론적 일부만 계산하고, 나머지는 캐시 값과 타입이 있는
  `FormulaUnsupportedReason`을 반환합니다.
- **내보내기와 진단:** CSV, HTML, Markdown 출력과 함께 시트·셀·수식 수,
  문서 속성, 기능 목록, parse provenance를 담은 `WorkbookReport` JSON을
  제공합니다.
- **이식 가능한 인터페이스:** 네이티브 CLI, PyPI에 배포된 Python
  바인딩([`rxls-py`](https://pypi.org/project/rxls-py/) / `import rxls`), npm에
  배포된 Node.js 네이티브 바인딩([`@rxls/node`](https://www.npmjs.com/package/@rxls/node)
  / `napi-rs`), npm에 배포된 브라우저·WASM 어댑터
  ([`rxls-wasm`](https://www.npmjs.com/package/rxls-wasm)), 소스에서 빌드하는
  로컬 stdio MCP 서버, 읽기 전용 VS Code 미리보기가 같은 코어 모델을 사용합니다.
  MCP 세션은 허용 경로 안에서만 동작하고 구조화 결과를 반환하며 XLSX/XLSM
  패키지를 보존합니다. 워크북 바이트는 프로토콜 메시지나 네트워크로 나가지
  않습니다.

```sh
cargo install rxls --version =0.3.1 --locked
rxls info book.xlsx
rxls diagnose book.xlsx
rxls csv book.xlsx --sheet 0 --max-output-bytes 1048576
```

별도 버전으로 배포되는 언어 바인딩은 PyPI와 npm에서 바로 설치할 수 있습니다.

```sh
pip install rxls-py
npm install @rxls/node
npm install rxls-wasm
```

로컬 stdio MCP 서버(`bindings/mcp`)는 아직 별도 배포하지 않았으며 소스
체크아웃에서 직접 빌드해 사용합니다.

```sh
cargo build --release --manifest-path bindings/mcp/Cargo.toml --locked
bindings/mcp/target/release/rxls-mcp --root /path/to/spreadsheets
```

패키지 API, 리소스 한도, 소스 빌드, 오류 계약은
[Python 바인딩 가이드(English)](bindings/python/README.md),
[Node.js 바인딩 가이드(English)](bindings/node/README.md),
[WASM 패키지 가이드(English)](bindings/wasm/npm/README.md)에, 9개 도구와
파일시스템 경계는 [MCP 서버 가이드(English)](bindings/mcp/README.md)에
정리되어 있습니다.

[0.3.1](https://crates.io/crates/rxls/0.3.1) 라이브러리와 CLI는 Rust 1.88 이상에서
사용할 수 있습니다. Rust 1.85를 유지한다면
[`rxls = "=0.1.4"`](https://crates.io/crates/rxls/0.1.4)로 고정하세요.
시연 영상과 기존 코퍼스 결과는 0.1.3 기준입니다.
[0.3.1 변경 기록](CHANGELOG.md#031---2027-01-01)과
[버전별 지원 범위](docs/compatibility.md#release-and-source-boundaries)를 참고하세요.
렌더러, `@rxls/render-worker`, Python 바인딩(`rxls-py`), Node.js 네이티브
바인딩(`@rxls/node`), 로컬 MCP 서버, VS Code 미리보기는 코어와 별도로 검증하고
배포합니다.

## 기여

코드 변경뿐 아니라 예제, 문서, 재현 가능한 버그 보고, 회귀 테스트도 환영합니다.
[첫 기여용 이슈](https://github.com/HyunjoJung/rxls/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22)나
[도움이 필요한 작업](https://github.com/HyunjoJung/rxls/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22help%20wanted%22)에서
시작해 보세요. [기여 가이드(English)](CONTRIBUTING.md#your-first-contribution)는
환경 설정, 관련 코드 위치, 변경 범위별 검증 명령을 안내합니다. 질문과 draft PR도
환영하며, 리뷰를 요청하기 위해 전체 릴리스 검증을 먼저 실행할 필요는 없습니다.
[Code of Conduct](.github/CODE_OF_CONDUCT.md)와
[Security Policy](.github/SECURITY.md)도 함께 적용됩니다.

### 기여자

`rxls`에 기여해 주신 분들입니다.

- [@Runeville](https://github.com/Runeville)
- [@vhmns14](https://github.com/vhmns14)
- [@yungSNAT](https://github.com/yungSNAT)

전체 목록은 [기여자 그래프](https://github.com/HyunjoJung/rxls/graphs/contributors)에서
볼 수 있습니다.

## 라이선스

[MIT License](LICENSE)로 배포합니다. 서드파티 의존성 라이선스는
[THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)에 정리했습니다. 공개된
[MS-XLS], [MS-XLSB], [MS-CFB], [ECMA-376], [ODF] 사양만 구현하며 Microsoft
소스를 포함하지 않습니다.

Microsoft와 Excel은 Microsoft 그룹사의 상표입니다. 이 프로젝트는 Microsoft와
제휴 관계가 없으며 Microsoft의 승인이나 후원을 받지 않습니다.

[MS-XLS]: https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/
[MS-XLSB]: https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xlsb/
[MS-CFB]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-cfb/
[ECMA-376]: https://ecma-international.org/publications-and-standards/standards/ecma-376/
[ODF]: https://docs.oasis-open.org/office/OpenDocument/v1.3/
