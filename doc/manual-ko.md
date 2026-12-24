# XAFSView 간단 사용 설명서

XAFSView 0.4.1 기준입니다. PLS-II 10C 빔라인에서 측정한 XAFS 데이터를
μ(E) 생성 → 배경 제거(AUTOBK) → EXAFS 피팅(FEFFIT) → in-situ 맵까지
처리하는 핵심 흐름만 다룹니다. 세부 옵션은 프로그램 안에서 항목 위에 마우스를
올리면 나오는 설명을 참고하세요.

## 1. 설치와 실행

- **Windows**: [릴리스 페이지](https://github.com/physwkim/feffit-rs/releases)에서
  `xafsview-windows-x86_64.zip`을 받아 아무 폴더에나 풀고 `xafsview.exe`를
  실행합니다. 설치 과정이 없습니다. FEFF8L 실행 파일(`feff8l/win64/`)도 같이
  들어 있습니다.
- **Linux / macOS**: 소스에서 빌드합니다 (Rust 1.95 이상).

    ```sh
    cargo run -p xafsview --release
    ```

- FEFF 계산기는 두 가지입니다. **FEFF10**은 프로그램 안에 내장되어 있어 기본값이고,
  **FEFF8L**은 함께 배포되는 외부 실행 파일을 호출합니다. Feff 탭에서 고릅니다.

## 2. 화면 구성

![메인 창](images/xv-main-folders.png)

- **메뉴**: File(프로젝트 열기·저장, Athena 프로젝트 열기·저장, 모든 결과의
  텍스트 저장), Periodic table(주기율표), Tools(도구 모음), Settings(글꼴·테마·MCP),
  Help(About).
- **탭**: Folders → Autobk → Feffit → Fit report → Atoms → Feff. 왼쪽부터
  일상적인 작업 순서입니다. 오른쪽의 **Plot Data…** 버튼은 파일 겹쳐 보기 창을
  엽니다.
- **상태 표시줄**(맨 아래): 마지막 작업 결과와 불러온 group 수. **Log** 버튼으로
  전체 기록을 봅니다.
- 팝업 창(Plot Data, In-situ map, Edit μ(E) 등)은 모두 독립된 OS 창이라 메인 창
  밖으로 옮겨 놓고 쓸 수 있습니다.

## 3. 작업 폴더 (Folders 탭)

**Sub base folder**에서 프로젝트 폴더 하나를 고르면 그 아래에 `Data`, `Autobk`,
`Feffit`, `Atoms`, `Results` 다섯 폴더가 만들어지고 각 작업 폴더로 지정됩니다.
필요하면 폴더마다 따로 바꿀 수 있습니다. 폴더 설정은 다음 실행 때도 유지됩니다.
전체 경로가 아니라 이름만 적으면 Sub base folder 안의 폴더로 읽고, Sub base
folder가 없으면 받지 않습니다.

| 폴더 | 들어가는 것 |
| --- | --- |
| Data | 원본 스캔 파일, 여기서 만든 `*.xmu` |
| Autobk | `*k.chi`, `*r.chi`, `*.bkg` (배경 제거 결과) |
| Feffit | `*k.dat` / `*r.dat` / `*q.dat`, `*.fit` (피팅 결과) |
| Atoms | `feff.inp`, FEFF가 만든 `feffNNNN.dat` (다른 결과가 이미 있으면 그 안의 `feff_2`, `feff_3` 폴더) |
| Results | Plot Data·In-situ map 등에서 내보낸 파일 |

Autobk나 Feffit 폴더가 비어 있으면 Data 폴더에, 그것도 비어 있으면 원본 스캔이
있던 폴더에 저장합니다. 쓸 폴더가 하나도 없으면 저장하지 않고 그 까닭을 알려
줍니다. 저장을 마치면 메시지에 그 폴더가 나옵니다.

처음 설정(Settings → Keep the work as → **HDF5 project**)에서는 처리나 피팅이
끝나도 결과 파일을 저절로 쓰지 않으며, 폴더를 정하지 않아도 됩니다. **Text
files**나 **Both**를 고르면 끝날 때마다 저장하고, **File → Write text files**로는
설정과 상관없이 모든 group의 파일을 한꺼번에 저장합니다. Atoms·Feff 탭의 파일과
저장 단추로 쓰는 파일은 늘 저장됩니다.

## 4. 데이터 열기와 μ(E) 만들기

Autobk 탭에서 **Open New file**을 누르면 아래 창이 뜹니다.

![Open data 창](images/xv-open-data.png)

1. 위쪽: Data 폴더의 원본 스캔 파일 목록입니다. **Up** / 하위 폴더 / **Browse…**로
   이동하고, 파일을 골라 `=>`로 오른쪽 **Selected Data**에 넣습니다. 잘못 넣은
   것은 `<=`로 뺍니다.
2. 아래쪽: 읽기 형식입니다. 헤더 줄 수, 열 수, 데이터 미리보기, **Mode**
   (Transmission / Fluorescence / Reference / Raw μ)와 열 역할(에너지, I0, IT …)이
   파일 헤더에서 자동으로 채워집니다. 10C 파일은 보통 그대로 두면 됩니다. 에너지와
   μ 두 열뿐인 파일은 Raw μ로 엽니다. 열을 하나 직접 고르면, 고르지 않은 나머지
   열은 그 열과 겹치지 않게 다시 정해집니다.
   Raw μ가 아니면 기준 포일 ln(IT/I_ref)(10C의 IR)도 group 안에 함께 남아
   Align / Calibrate의 기준 포일 정렬에 쓰입니다. 포일이 없으면 I_ref를 none으로
   둡니다.
3. **Autobk Start**를 누르면 선택한 파일마다 μ(E)를 만들어 **group**으로 등록하고,
   곧바로 배경 제거까지 끝냅니다. 설정이 Text files나 Both이면 `*.xmu`로도
   저장하는데, 같은 이름의 원본이나 다른 스캔의 `*.xmu`가 이미 있으면 덮어쓰지
   않고 `_2`, `_3`을 붙입니다.

여러 파일을 한꺼번에 넣으면 첫 파일의 열 설정이 모두에 적용됩니다. in-situ
시리즈는 이렇게 한 번에 여는 것이 편합니다. 이미 만들어 둔 `*.xmu`도 같은 방법으로
엽니다.

숫자 줄이 시작된 뒤 빈 줄이나 글자만 있는 줄이 나오면 그 앞까지만 읽고, 숫자가
모자라는 줄은 뺍니다. `*****`처럼 숫자로 적히지 않은 값은 값이 없는 점으로 둡니다.
이렇게 읽지 못한 것이 있으면 읽기 형식 아래와 Log에 파일 이름과 함께 알려 줍니다.
스캔이 짧아 보이면 먼저 여기를 확인하십시오.

한 파일에 같은 에너지가 여러 번 있으면 Athena처럼 에너지마다 첫 점만 남기고 나머지는
뺍니다. 첫 점에 값이 없으면 값이 있는 다음 점을 남깁니다. 몇 개를 어느 에너지에서
뺐는지는 Log에 파일 이름과 함께 알려 줍니다.

에너지가 keV로 적힌 파일은 eV로 바꾸어 읽습니다. 에너지 열 옆의 **Energy unit**이
auto이면 파일마다 숫자와 열 이름을 보고 단위를 정하며, 괄호 안에 지금 보이는 파일의
단위를 보여 줍니다(auto (eV), auto (keV)). keV로 보고 바꾼 파일은 Log에 이름과 함께
알려 줍니다. 열 이름에 단위가 없으면서 에너지가 큰 쪽부터 적혀 있거나 간격이 5 eV
이상인 파일은 keV인지 알아내지 못할 수 있으니, 이때는 keV를 직접 고르십시오. 직접
고른 단위는 그 형식으로 읽는 모든 파일에 적용되고, 에너지 열을 바꾸면 auto로
돌아갑니다.

### 프로젝트 파일 (.h5)

하던 작업을 통째로 저장했다가 나중에 이어서 할 때 씁니다.

- **File → Save project**: 지금 세션을 그 세션의 파일에 저장합니다. 열었거나
  마지막으로 저장한 파일이 그 세션의 파일이고, 아직 없으면 어디에 저장할지
  묻습니다. **Save project as…**는 늘 묻고, 그때부터는 새로 고른 파일이 세션의
  파일입니다.
- **File → Open project (.h5)…**: 파일에 든 세션을 지금 세션 자리에 엽니다.
  지금 세션에서는 폴더 설정만 남습니다.
- **File → Add groups from project…**: 다른 프로젝트 파일의 group만 지금
  세션에 더합니다. 피팅이나 창의 내용은 가져오지 않습니다.

파일에는 모든 group의 스펙트럼과 처리 설정·결과, Feffit 탭의 경로·변수·피팅
결과와 여러 group의 피팅 결과, Atoms·Feff 탭과 feff.inp, LCF·PCA·피크
피팅·MBACK·Data watcher·Plot Data 창, wavelet 설정과 in-situ 맵이 들어갑니다.
wavelet 맵과 그래프에 보이는 범위, 어떤 group도 만들지 않은 탭·창의 설정, 작업
폴더는 들어가지 않습니다.

저장은 누른 순간의 상태로 하며, 쓰는 동안 계속 작업해도 됩니다. 쓰는 중에 다시
저장하면 그 순간의 상태가 이어서 저장됩니다. 저장이 실패하면 전에 있던 파일은
그대로이고, 창도 닫히지 않습니다. 파일에 넣지 못한 부분이 있으면 상태 표시줄과
Log에 이름과 이유가 나옵니다.

연 뒤나 저장한 뒤에 다른 프로그램(또 하나의 XAFSView 포함)이 그 파일을 바꿨으면
Save project는 덮어쓰지 않고 그렇게 알립니다. Save project as…로 다른 파일에
저장하거나, 거기서 같은 파일을 골라 바꿔 쓰면 됩니다. XAFSView 프로젝트가 아닌
파일은 어느 쪽으로도 덮어쓰지 않습니다.

**저장하지 않은 작업.** 프로젝트를 열거나 창을 닫을 때 파일에 없는 작업이 있으면
무엇이 있는지 보여 주고 묻습니다. 저장한 뒤에 프로젝트 파일이 지워지거나 옮겨지거나
다른 프로그램이 바꿨으면 저장한 작업도 파일에 없는 것으로 보고, 이유와 함께
묻습니다("a.h5 is gone", "a.h5 was changed by another program"). 파일이 있는
드라이브가 2초 안에 답하지 않아도 묻습니다. 목록에서 다른 group을 고르거나 체크하는
것, 그래프에 무엇을 보일지 고르는 것은 작업으로 치지 않지만, 저장할 때는 함께
저장됩니다.

- **Save**: 저장이 끝난 뒤에 열거나 닫습니다.
- **Don't save**: 그 작업은 사라집니다.
- **Cancel**: 아무 일도 일어나지 않습니다.

창을 닫을 때 피팅이나 FEFF가 돌고 있으면 "Still running, its result will be
lost: …"로 따로 알립니다. 그 결과는 Save를 눌러도 저장되지 않으니, 필요하면
Cancel을 누르고 끝나기를 기다리십시오. 넣지 못한 부분이 있는 저장은 저장한
것으로 치지 않으므로 다시 묻습니다. 묻는 동안 MCP로 저장되었으면 "Saved in …
meanwhile"이라고 보여 주고, 답은 그대로 기다립니다.

파일 읽기나 여러 group의 처리·피팅이 도는 동안에는 프로젝트를 열 수 없습니다.
FEFF가 도는 동안 열면 그 실행은 계속되지만 결과는 세션에 들어가지 않고, 어느
폴더에서 어떻게 끝났는지만 Log에 남습니다.

**프로그램이 갑자기 꺼졌을 때.** 저장하지 않은 작업이 있으면 XAFSView가 자기
폴더에 복구 파일을 따로 씁니다. 프로젝트 파일은 건드리지 않습니다. 앞서 쓴 지
2분이 지난 뒤 2초 동안 손을 멈추면 쓰고, 멈추지 않아도 4분이 되면 씁니다. 그래서
꺼질 때 잃는 것은 길어야 마지막 4분 남짓의 작업입니다. 마우스 버튼을 누르고 있는
동안에는 쓰지 않습니다. 쓸 때마다 창이 잠깐 멈추는데, 피팅까지 마친 group 50개에서
0.05초, 500개에서 0.3초쯤입니다(첫 번째는 0.6초쯤).

다음에 켜면 **Recovered work** 창이 어느 프로젝트의 작업인지, 언제 것인지, group이
몇 개인지 보여 줍니다.

- **Open**: 그 작업을 엽니다. 아직 저장하지 않은 작업이므로 Save project로
  저장하십시오. 원래 프로젝트 파일이 그사이 바뀌었거나 읽을 수 없으면 세션에
  파일이 없는 상태로 열리고, 저장할 때 어디에 저장할지 묻습니다.
- **Delete…**: 지웁니다. 다른 사본은 없습니다.
- **Later**: 그대로 두고 다음에 켤 때 다시 묻습니다.

복구 파일은 저장하거나, 묻는 창에서 Don't save로 떠나면 없어집니다. 쓰지 못하면
(디스크가 찼거나 권한이 없을 때) Log에 한 번 알립니다.

Settings에서 저장 방식을 **Text files**로 골랐으면, 프로젝트 파일에서 열었거나
한 번 저장한 세션에서만 묻고 복구 파일을 씁니다.

MCP로는 도구 `project`가 같은 일을 합니다(`save`, `open`, `add`,
`list_recovery`, `delete_recovery`). 저장하지 않은 작업이 있으면 `open`은
거절되고, `drop_unsaved`를 주어야 엽니다. 파일에 넣지 못하는 부분이 있는 세션은
그래도 거절되며, 창에서 사용자만 버릴 수 있습니다.

### Athena 프로젝트 (.prj)

![File 메뉴](images/xv-file-menu.png)

- **File → Open Athena project (.prj)…**: Athena나 Larch가 저장한 `.prj`를
  엽니다. 레코드 하나가 group 하나가 되고, 레코드에 적힌 설정(E₀, pre-edge·
  normalization 범위, Rbkg, 스플라인 범위와 clamp, FT·역변환 창)으로 바로 배경
  제거까지 합니다. 에너지 보정(E shift)은 에너지 축에 더해집니다. 설정은
  Athena가 처리할 때와 같은 뜻으로 읽습니다. Nnorm(Athena는 항의 개수 1~3)은
  차수(0~2)로, Slight·Strong 같은 clamp 이름은 Athena의 값(3, 24 등)으로
  읽고, Athena는 clamp를 늘 다섯 점에 걸므로 nclamp는 5가 됩니다. 배경
  표준(background standard)이 프로젝트 안의 다른 레코드이면 그 레코드의
  χ(k)를 먼저 구해 배경 제거에 쓰고, Autobk 탭의 Theory 칸에 나타납니다. 표준으로
  쓰인 group에 또 다른 배경 표준이 있으면 그 표준은 쓰지 않고 계산하므로 χ(k)가
  저장할 때와 달라질 수 있고, 그런 group은 모두 Log에 이름이 적힙니다.
  XANES 레코드는 Athena처럼 정규화까지만 하고(배경 표준은 그 group을 μ(E)로
  바꾸면 쓰입니다), χ(k)만 든 레코드는 χ(k)로 열고, 종류가 적히지 않은 레코드(예전 Athena 0.8의 일부)는 Athena처럼 아무
  처리 없이 μ(E)만 엽니다. χ(R)·χ(q) 레코드는 건너뜁니다. Athena가 기준 포일을
  담아 둔 'Ref …' 레코드는 짝 group 안의 기준 포일로 들어가고, 목록에 따로
  나오지 않습니다. 포일이 데이터의 일부 에너지에서만 측정되었으면 나머지
  점은 값 없이 두고 Log에 그 범위를 적습니다. 이름으로 어느 쪽이 포일인지 알 수 없는 짝은 두 group으로
  두고 Log에 적습니다. Athena에서 스펙트럼을 자른 뒤 길이가
  달라진 I0·signal·stddev는 읽지 않습니다. 레코드의 점은 에너지(또는 k)가
  커지는 순서로 정렬해 읽으며, 다시 저장하면 그 순서로 적힙니다. 그대로 읽지
  못한 설정, 건너뛴 레코드와 배열은 Log에 적힙니다.
- **File → Save as Athena project (.prj)…**: Run 체크된 group들(체크가 없으면
  현재 group)을 `.prj` 하나로 저장합니다. group마다 처리에 쓴 설정을 함께
  적습니다. 배경 제거를 하지 않은 group(XANES, χ(k)만 든 것 등)은 가져온
  레코드의 설정과 종류를 그대로 적고, χ(k)만 든 group은 FT·역변환 창을 그
  group에 마지막으로 쓴 값으로 적고, XAFSView에서 배경 제거를 한 group은
  μ(E) 레코드로 적습니다. 배경 표준은 그 χ(k)를 가진 group(기준
  포일이 표준이면 그 포일이 든 group)을 함께
  저장할 때만 Athena의 배경 표준으로 남고, 아니면 그 group과 그 group을 다시
  표준으로 쓰는 group이 Log에 적힙니다. Athena에서
  가져온 group은 원래 레코드의 나머지 항목과 그 프로젝트의 journal(메모)도
  그대로 다시 씁니다. 프로젝트의 그 밖의 설정(플롯 설정, 피팅 구간 등)도 다시
  씁니다. 다만 저장하는 파일에 없는 group을 가리키는 설정은 빼고 Log에
  적습니다. 레코드에는
  μ(E)와 I0(Athena에서 가져온 group이면 signal과 stddev도)만 들어가므로
  It·If·Iref는 저장되지 않습니다. group 안의 기준 포일은 Athena처럼 그 group과
  짝지은 'Ref …' 레코드로 저장됩니다. 그 밖의 참조(reference) 짝은 두 group을
  함께 저장할 때만 이어지고, 하나만 저장하면 연결을 지웁니다. Athena에 없는
  창 함수 Fha, Bes는 hanning, kaiser-bessel로, 3차 정규화는 Athena의 최고인
  2차로 적습니다. 정수가 아닌 clamp(Athena는 정수로 읽음)와 nclamp가 5가 아닌
  group(Athena는 5로 처리)도 이런 내용과 함께 Log에 남습니다. 에너지나 값이
  빠진 점은 그대로 적어 다시 열 때도 빠진 점이 되지만, Athena는 그런 group을
  잘못 계산하거나 계산하지 못하므로 어느 group인지 Log에 적습니다. 상태
  표시줄의 "N note(s) on the save"는 Log에 남긴 이런 알림의 수이며, 저장하지
  못한 group의 수가 아닙니다. `.prj`에는 group만 들어가므로, 체크하지 않은
  group이나 피팅·FEFF 경로·LCF·PCA 같은 나머지 작업이 있으면 저장 메시지 끝에
  "Not in the file: …"로 적습니다.
- JSON 형식으로 저장된 `.prj`도 엽니다. LCF·PCA 같은 분석 설정은 읽지 않고,
  저장은 늘 Perl 형식으로 합니다.

## 5. 배경 제거 (Autobk 탭)

![Autobk 탭 위쪽](images/xv-autobk-top.png)

- **Data** 묶음: 현재 group을 고르는 드롭다운과 **Data…** 버튼. Data 창에서
  group을 지우거나 순서를 바꾸고, group마다 **Run 체크**를 켜고 끕니다. 체크는
  일괄 작업(Edit μ(E)의 "Remove in N checked groups", Feffit의 Batch)의
  대상을 정합니다.
- **Autobk parameters**: 위 두 칸은 배경, 아래 두 칸은 푸리에 변환입니다.
  - 왼쪽 위: E₀(auto 또는 직접 입력), edge step(step: auto면 정규화가 맞춘
    값, 끄면 고정값), Rbkg, pre-edge/normalization 범위(auto 또는
    Pre1·Pre2·Nor1·Nor2·Nnorm).
  - **Spline**: 배경 스플라인을 맞추는 k 범위(spline kmin, spline kmax.
    spline kmax를 auto로 두면 그룹마다 데이터가 끝나는 k까지),
    dk, kweight, window와 양 끝 clamp(clamp lo, clamp hi), clamp를 거는 점의
    수(nclamp, Athena는 5).
  - **FT**: 푸리에 변환 창(kmin, kmax, dk, kweight, Window).
  - **Back FT**: 역변환 창(rmin, rmax, dr, R window).

  스플라인 범위와 FT 창은 따로입니다. FT 창을 옮겨도 배경과 χ(k)는 그대로이고
  χ(R)만 바뀝니다.
- 현재 group을 바꾸면 그 group을 처리할 때 쓴 설정(Theory 표준 포함)이 칸에
  다시 나타납니다.
  칸을 고치면 현재 group에 바로 미리 보기로 적용되므로, 고친 값은 그 group의
  설정이 됩니다. Athena에서 가져온 group은 처리하지 않은 것(XANES, 종류가 없는
  레코드)도 레코드에 적힌 설정이 나타납니다. 그 밖에 아직 처리하지 않은 group으로 바꾸거나, 칸의 값이 아직 어느
  group에도 적용되지 않았으면(MCP로 바꾼 값 등) 칸은 그대로 두고 다음 처리에
  씁니다.
- auto를 끄면 칸은 그 group에 정해 둔 값에서 시작하고, 정해 둔 값이 없으면
  처리할 때 찾은 값에서 시작합니다. pre-edge나 normalization 범위가 통째로
  데이터 밖이면 가장 가까운 끝의 점들로 맞추고, 그렇게 했다고 이 탭에 나옵니다.
- 직접 입력한 E₀가 그 group의 데이터 밖이면, Larch처럼 μ(E)에서 찾은 E₀로
  계산합니다. 입력한 값은 칸에 남고, 입력한 E₀와 실제로 쓴 E₀가 이 탭과 Log에
  group 이름과 함께 나옵니다.
- Theory 표준의 k 범위가 배경의 k 범위보다 짧으면, Larch·Athena처럼 표준이 없는
  구간은 표준의 끝 값으로 계산합니다. 현재 group이 그렇게 처리된 것이면 Theory 칸
  아래에 표준이 덮는 k 범위가 나타나고, 처리할 때마다 해당하는 group의 이름과 함께
  Log에도 적힙니다. 가능하면 배경의 k 범위를 모두 덮는 표준을 쓰십시오. 표준
  파일은 읽을 때 k가 커지는 순서로 정렬됩니다. 숫자가 아닌 점이 있는 파일은
  불러오지 않으며, 쓰던 표준이 그대로 남습니다.
- χ(k)만 든 group은 FT와 Back FT 칸만 쓰입니다. E₀·normalization·Spline·Theory
  칸은 꺼지고 그 까닭이 위에 적힙니다.
- **Autobk Start**: 현재 group을 처리해 χ(k), χ(R)을 계산합니다. 설정이 Text
  files나 Both이면 `*k.chi`, `*r.chi`, `*.bkg`를 Autobk 폴더에 저장합니다.
- **Multiple AUTOBK**: 불러온 모든 group을 지금 파라미터로 일괄 처리합니다. 두
  단추 모두 χ(k)만 든 group은 그 χ(k)를 푸리에 변환만 합니다.

그래프는 **Graph type**으로 바꿉니다. `XMU + BKG`(μ(E)와 배경), `*K.CHI`(kʷχ(k)),
`*R.CHI`(|χ(R)|), `*Q.CHI`, 미분 그래프, `Normalize`(정규화 μ(E)).

![μ(E)와 배경](images/xv-autobk-mu.png)

![χ(k)](images/xv-autobk-chik.png)

![χ(R)](images/xv-autobk-chir.png)

**Show all groups**를 켜면 불러온 group을 전부 겹쳐 그리고, **Stacking** 값으로
위아래 간격을 둡니다.

![66개 group 겹쳐 보기](images/xv-autobk-all-groups.png)

그래프 툴바는 모든 그래프에서 같습니다. 주요 버튼은 확대(돋보기, 끌어서 상자로
확대), 이동(Pan), 전체 보기, X·Y 자동 범위, X·Y 로그 축, 격자, 곡선 모양(선·점),
복사·저장·인쇄입니다. 오른쪽 끝 `≡` 메뉴에는 범례, 관심 영역, 곡선 통계,
확대·축소·되돌리기(Zoom back), 십자선 켜기·끄기, 화살표 키로 이동이 있습니다.
마우스 휠 확대·축소는 꺼져 있으니 상자 확대나 툴바·메뉴 버튼을 쓰세요.
`*K.CHI` 그래프의 음영 띠는 FT 창(kmin–kmax), `*R.CHI`의 띠는 R 창이며, 띠
가장자리를 끌어 범위를 바꿀 수 있습니다.

## 6. 글리치 제거·자르기·스무딩 (Edit μ(E))

Autobk 탭의 **Edit μ(E)** 버튼(또는 Tools 메뉴)으로 엽니다.

![Edit μ(E) 창](images/xv-edit-mu.png)

- **Deglitch**: **Find**가 튀는 점을 자동으로 찾고(기준 nσ), **Remove**가 지웁니다.
  찾은 점의 표시는 검색한 스펙트럼에만 나오고, 그 group의 데이터가 바뀌거나 다시
  찾았을 때 튀는 점이 없으면 사라집니다.
  **Remove in N checked groups**는 체크한 group 전부에 적용합니다. 점 하나는
  에너지를 입력하거나 그래프에서 클릭한 뒤 **use clicked**로 지정해 **Remove
  point**, 구간은 **Remove range**로 지웁니다.
- **Trim**: 지정한 에너지 구간만 남깁니다.
- **Smoothing**: Lorentzian 또는 Gaussian 폭(σ, eV)으로 스무딩합니다.
- **Undo last edit**로 되돌립니다. 편집 뒤에는 **Autobk Start**를 다시 눌러 χ를
  갱신하세요.

## 7. 파일 겹쳐 보기 (Plot Data)

탭 줄 오른쪽의 **Plot Data…**로 엽니다. 디스크의 결과 파일을 골라 겹쳐 그리는
창입니다.

![Plot Data 창](images/xv-plot-data.png)

- **ADD or DEL Data Files…**: file type(`*.xmu`, `*.chi`, `*.dat`, `*.fit`,
  `*.bkg`, `*.result`, raw data)과 graph item(`k.chi`, `r.chi` …)을 고른 뒤
  파일을 선택합니다. raw data는 μ(E)를 만들기 전의 원본 스캔 채널(I0, IT 등)을
  그대로 그려 스캔 상태를 확인하는 용도입니다. raw data와 `*.result`를 뺀
  파일은 행 순서와 상관없이 x가 커지는 순서로 정렬해 그립니다.
- **Add loaded groups**: 지금 메모리에 있는 group을 전부 추가합니다.
- **Display**: k-weight, Stacking, Same height(높이 맞춤), 평균, 5점 스무딩,
  배경색. 높이가 없는(값이 일정한) 곡선은 Same height로 맞출 수 없어 그대로
  그리고, 그 이름을 Same height 아래에 알려 줍니다. 평균은 x 범위가 겹치는
  곡선이 두 개 이상일 때만 그려지고, 그려지지 않으면 그 이유를 체크 상자
  아래에 알려 줍니다.
- **2D / 3D lines / 3D surface**(Display 맨 위): `3D lines`는 불러온 파일과
  group을 곡선마다 한 줄씩 깊이 방향(curve 번호)으로 늘어놓고, `3D surface`는
  곡선들의 x 범위가 겹치는 구간을 하나의 면으로 이어 그립니다. 면은 높이(y)에
  따라 색이 바뀌고, 곡선이 두 개 이상이며 x 범위가 겹쳐야 그려집니다. 곡선
  이름과 색은 그림 아래에 나옵니다. k-weight, Same height, 스무딩은 3D에도
  적용되지만 Stacking, 평균, Feffit에서 보낸 fit은 2D에서만 그려집니다.
- **Multiple peak catching**: 지정 구간에서 곡선마다 최대(Max)·최소(Min) 위치
  또는 지정한 y값을 지나는 x(x at y)를 표로 뽑습니다.
- **Save in single file…**: 지금 보이는 곡선을 그려진 그대로 한 파일(Origin에서
  바로 읽는 형식)로 저장합니다. 2D에서는 Stacking이 적용된 값과 함께, 그려져
  있으면 평균과 Feffit에서 보낸 fit도 들어가고, 3D에서는 불러온 파일과 group의
  곡선만 Stacking 없이 들어갑니다.

3D 화면은 마우스로 끌면 회전, Ctrl을 누르고 끌면 이동, 휠로 확대·축소합니다.
**Reset view**는 처음 시점으로 돌아가고, **View** 메뉴는 Front / Back / Top /
Bottom / Right / Left / Side 방향으로 바로 돌립니다.

## 8. EXAFS 피팅 (Feffit 탭)

준비물은 두 가지입니다. 배경 제거가 끝난 group의 χ(k), 그리고 FEFF가 만든 산란
경로 파일 `feffNNNN.dat`(9장 참고).

![Feffit 탭](images/xv-feffit.png)

1. **Transform**: 피팅에 쓸 k 창(kmin, kmax, dk, kweight, 창 함수)과 R 범위(rmin,
   rmax, dr), fit space(k / R / q)를 정합니다.
2. **Paths › Add feff path…**로 경로 파일을 추가합니다. 체크 상자로 피팅에
   넣을 경로를 고릅니다. 목록의 파일 이름 뒤에 경로 번호가 나옵니다.
3. 경로 하나를 고르면 아래에 **Per-path parameters**(N, σ², third, fourth)와
   공통 **Wiring**이 나옵니다. 각 값은 `guess`(피팅 변수), `set`(고정),
   식(다른 변수로 표현) 중 하나입니다. 기본 연결은 진폭 = amp·N, E₀ 이동 =
   del_e0, ΔR = alpha·reff, σ²는 경로마다 따로 변수입니다.
4. **Fit** 드롭다운: `Fit`(최소제곱 피팅), `No fit`(현재 값으로 모델만 계산),
   `Only FT`(데이터만 변환).
5. **Run**. 그래프에 data와 fit이 겹쳐 그려지고, 상태 표시줄에 χ²ᵣ, R-factor,
   독립 변수 수가 나옵니다. 설정이 Text files나 Both이면 결과 파일은 Feffit 폴더에
   저장됩니다.

**변수 범위**: **Global variables**와 **Per-path parameters**에서 `guess`인 값
옆에는 칸이 두 개 더 있습니다. 앞 칸이 최솟값(min), 뒤 칸이 최댓값(max)이고,
피팅은 이 범위 안에서만 값을 찾습니다. 칸을 비우면 그쪽 범위가 없다는 뜻으로
`-∞` / `∞`가 표시됩니다. 예를 들어 σ²가 음수로 가지 않게 하려면 min에 0을
넣습니다. 시작값이 범위 밖이면 가까운 끝값에서 시작합니다. 끝값에서 시작하면
값이 그 자리에 머물 수 있으므로, 범위 안쪽에서도 한 번 더 맞춰 보고 더 잘 맞은
결과를 씁니다. 그래서 larch(lmfit)보다 나쁘게 맞는 일은 없고, 더 잘 맞을 수
있습니다. min이 max보다 크면 두 값을 바꿔 씁니다. min과 max가 같으면 피팅할
여지가 없어 Run이 오류로 멈춥니다.

전체 보고서는 **Fit report** 탭에 있습니다. 통계, 변수 값 ± 오차, 경로별
파라미터 순서입니다. 경로 번호는 변수 이름 끝의 번호와 같고(`sig2`는 경로 2),
번호마다 파일 이름이 함께 나옵니다.

오차나 χ²ᵣ 자리에 줄표(—)가 나오면 그 피팅으로는 값을 정할 수 없다는 뜻이고,
통계표 아래와 보고서에 이유가 함께 나옵니다. 변수가 min이나 max에 걸려 끝나면
그 변수와 그것만으로 정해지는 값에 줄표가 나오고, 다른 값의 오차는 그대로 나옵니다.
나머지 이유에서는 모든 오차가 줄표입니다.

- 독립 데이터 점이 변수보다 많지 않음: k나 R 범위를 넓히거나 변수를 고정합니다.
- 변수가 min이나 max에 걸려 끝남: 범위를 넓히거나 지우고, 아니면 고정합니다.
- 데이터가 그 변수를 정하지 못함: 변수를 고정합니다.
- 피팅이 데이터와 정확히 같음: 남는 차이가 없어 오차를 구할 수 없습니다.
- 탐색이 수렴하기 전에 멈춤: 더 나은 시작값으로 다시 실행합니다.

일괄 피팅의 항목 저장 파일에는 줄표 대신 NaN이 들어갑니다.

![Fit report 탭](images/xv-fit-report.png)

- **Save result**: 현재 Fit report 텍스트를 파일로 저장합니다. **Load result**는
  저장해 둔 텍스트 파일을 팝업 창에 보여 줍니다(피팅 설정을 복원하지는
  않습니다). **Load inp**는 예전 feffit `.inp`를 읽습니다. 경로 파일은 `.inp` 옆에서
  먼저 찾고, 없으면 FEFF를 돌린 폴더(Atoms, `feff_2`, …)에서 찾습니다. 폴더마다
  내용이 다르면 어느 폴더의 것을 썼는지 알려 줍니다.
  경로 번호 0에 적은 값(`s02 0 amp`)은 그 값을 따로 적지 않은 모든 경로에
  들어갑니다. Demeter가 읽는 다른 이름과 구분 기호(`kw`, `ss2`, 빈칸, `=`,
  `:`, 쉼표)도 같은 뜻으로 읽습니다. 탭에 담을 수 없는 모델(`next` 뒤의 두 번째
  데이터, `include`, `local`, 정수가 아닌 경로 번호)이면 그 줄을 알리고 읽지
  않으며, 이때 탭은 그대로 남습니다. 모델은 그대로 읽고 일부 줄만 읽지 못했으면
  그 줄을 Log에 적습니다. 두 번 정의한 이름이나 모르는 함수처럼 피팅이 멈출
  줄도 읽을 때 미리 Log에 적습니다. `.inp` 파일 하나가 피팅 전체를 정합니다. `nofit` 줄이
  없으면 피팅하고, 피팅 공간이 없으면 R 공간에서 피팅합니다. 파일에 없는 k·R
  범위, dk, dr, k-weight, 창은 탭의 값을 그대로 쓰고, 그 이름과 값을 Log에
  적습니다.
- **Send to Plot Data**: data·fit 곡선을 Plot Data 창으로 보냅니다. k와
  K+Q에서는 kʷ·χ(k), R에서는 |χ(R)|, Q에서는 |χ(q)|로 보냅니다. Plot Data의
  R·q 파일은 모두 크기(magnitude)이므로, 그래프에 Re, Im, Ph를 띄워 두었어도
  크기를 보냅니다. `Only FT`로 실행했으면 data만 보냅니다. fit은 2D 그래프의
  x축과 y축이 모두 fit과 같을 때만 그려지고, 아니면 이유를 알려 줍니다. 예를
  들어 k.bkg 그래프는 μ₀−μ이므로 k 공간 fit(kʷ·χ(k))을 그리지 않습니다. 저장한
  `.result` 파일은 파일 머리글에 적힌 축을 따릅니다.
- **Batch…**: 같은 모델을 체크한 여러 group에 한꺼번에 적용하고 결과를 표로
  모읍니다. **Save items**는 항목별로 표를 저장합니다. 열 번호는 변수 이름 끝의
  경로 번호이고, 각 번호의 파일은 머리글에 적힙니다. `feffNNNN.dat`의 숫자와는 다를
  수 있습니다. 피팅한 경로 가운데 번호가 from–to 범위를 벗어난 것은 저장되지 않으며,
  상태 줄과 Log에 그 경로의 번호와 파일이 나옵니다.
- 피팅한 뒤 group을 다시 처리하면 결과에 **stale** 표시가 붙습니다. 결과는 남아
  있고, 저장한 파일의 머리글에는 피팅할 때의 처리 조건이 적힙니다. 새 데이터로
  보려면 다시 피팅하세요.

## 9. FEFF 경로 만들기 (Atoms → Feff 탭)

![Atoms 탭](images/xv-atoms.png)

**Atoms** 탭에 결정 구조를 넣습니다. 격자 상수(a, b, c, α, β, γ), 공간군 번호,
비대칭 단위 원자(원소, 분율 좌표)와 흡수 원자(abs), 흡수단(K / L1 / L2 / L3),
클러스터 크기. **Build feff.inp**를 누르면 대칭을 전개해 `feff.inp`를 만들고
오른쪽에 미리 보여 줍니다.

![Feff 탭](images/xv-feff.png)

**Feff** 탭에서는 그 `feff.inp`를 고쳐 쓰거나(**Load…** / **Save…**) FEFF 버전을
고른 뒤 **Run FEFF**를 누릅니다. 끝나면 `feffNNNN.dat` 경로 파일이 생기고, 이것을
Feffit 탭의 **Add feff path…**로 불러옵니다. **View Structure**는 클러스터와
경로를 3D로 보여 줍니다.

## 10. In-situ 맵 (스캔 시리즈)

Tools › **In-situ map (scan series)…** 또는 Autobk 탭의 Analysis 묶음에서 엽니다.
시리즈 스캔을 한 번에 열어 group으로 만들고 배경 제거까지 끝낸 상태에서
시작합니다.

![In-situ RDF 맵](images/xv-insitu-rdf.png)

- **Build from loaded groups**: `RDF |χ(R)|`은 group마다의 |χ(R)|을, `XANES μ(E)`는
  정규화 μ(E)(norm 또는 flat)를 공통 에너지 격자에 올려 한 줄씩 쌓습니다. 첫
  스캔이 맨 위입니다. 격자(Start / Stop / Steps)는 불러온 group들이 공통으로
  측정된 범위를 따라가고, 직접 입력한 값은 그대로 남습니다. **From data**를 누르면
  입력한 값을 버리고 다시 group을 따라갑니다. 스캔이 측정되지 않은 에너지는 값 없이
  회색으로 그리고(저장 파일에는 NaN, 뜻은 x 열 제목에 적힘) 그 스캔의 이름을 알려 줍니다. 정규화되지
  않은 group은 XANES 맵에서 빼고 이름을 알려 줍니다. **Build map**으로 그리고, Autobk 파라미터를 바꾼 뒤에는
  **Re-reduce & build**로 재처리와 맵 생성을 한 번에 합니다. 맵을 만든 group이
  바뀌거나 지워지면 맵은 남고, 그 group의 이름이 맵 위에 주황색으로 표시됩니다.
  저장 파일에는 이름 없이 그렇다는 표시만 적히고, 그 파일을 이 창에서 다시 열면
  표시도 함께 보입니다. 새 데이터로 보려면 **Build map**을 다시 누르세요.
- **Open series file (.dat)…**: 예전 BL10C 프로그램이 내보낸 시리즈 파일
  (`RDF.dat`, `XANES.dat`, `*_Sub_*.dat`)과 이 창의 Save map 결과를 그대로 엽니다.
  에너지가 내려가는 순서로 기록된 파일도 올바르게 열립니다.
- **Reference (subtract)**: 기준 스캔을 골라 모든 줄에서 빼면 변화량만 보입니다.
- **Autoscale** 또는 min / max로 색 범위를 정합니다.

맵 위의 **2D map** / **3D surface** 단추로 맵을 3D 면으로 바꿔 볼 수 있습니다.
x(R 또는 에너지)를 가로로, 스캔 번호를 깊이로, 값을 높이로 그리고, 색은 2D
맵과 같습니다(기준 스캔을 빼면 파랑-흰색-빨강). Reference, Autoscale, min / max를
바꾸면 3D에도 바로 반영됩니다. 마우스 조작은 Plot Data의 3D와 같고, 프로파일을
고르는 클릭과 Marker 선은 2D에서만 됩니다.

![In-situ XANES 맵](images/xv-insitu-xanes.png)

맵을 클릭하거나 드래그하면 아래에 **Profile**이 나옵니다. `Scan curve`는 클릭한
스캔의 곡선, `Time trace`는 클릭한 x 위치의 값이 스캔에 따라 변하는 추이입니다.
**Marker**를 켜면 맵에 선택 위치가 선으로 표시됩니다.

![프로파일 피크 피팅](images/xv-insitu-fit-peaks.png)

**Fit peaks**는 프로파일에 Gaussian 피크를 맞춥니다(선형 배경, 모든 피크의
FWHM 공유, 최대 개수는 peaks max). 피크 위치·FWHM·면적과 오차가 왼쪽에 나옵니다.
점이 6개 이상이어야 하고, 오차를 정할 수 없으면 —로 표시합니다. 맞출 수 없는
프로파일이면 그 이유(피크가 없음, 피크가 점 사이나 범위 밖으로 벗어남 등)를 알려
줍니다.
**Save map (.dat, Origin-ready)…**는 보이는 맵을 탭 구분 행렬로 저장합니다.

## 11. 그 밖의 도구 (Tools 메뉴)

![Tools 메뉴](images/xv-tools-menu.png)

| 메뉴 | 하는 일 |
| --- | --- |
| Edit μ(E) | 6장의 편집 창 |
| Ion chamber / gas absorption | 이온 챔버 가스·압력에 따른 흡수율과 플럭스 |
| Powder weight | 목표 흡광도에 필요한 분말 시료 무게 |
| XANES tools | 피크·골·반높이 커서, arctangent 단계 빼기 |
| MBACK / NEXAFS normalization | 원자 산란 인자 표에 맞춘 정규화. Pre-edge와 정규화 범위는 그 스펙트럼을 Autobk 탭에서 정규화할 때 쓴 값을 그대로 씁니다. 고른 원소의 흡수단이 E₀에서 50 eV 넘게 떨어져 있으면 주황색으로 알려 줍니다. E₀에서 찾은 흡수단이 K나 L이 아니면(M5 등) 원소와 흡수단을 직접 정해야 실행할 수 있습니다. E₀에서 μ(E)나 f2가 올라가지 않거나, 아직 계산하지 않은 스펙트럼의 E₀가 데이터의 에너지 범위 밖이면 이유를 알려 주고 맞추지 않습니다 |
| Merge | 여러 스캔의 평균과 퍼짐 (Athena의 merge) |
| Align / Calibrate | 표준에 맞춘 에너지 정렬, 흡수단 에너지 보정 |
| Difference / Log-ratio | 차이 스펙트럼과 넓이, 로그비·위상차 cumulant |
| Self-absorption | 형광 데이터의 자기흡수 보정 |
| Rebin | 촘촘한 quick/fly 스캔을 Athena의 세 구간 격자로 다시 나누기 |
| Data type | 그룹의 데이터 종류(μ(E), XANES, norm(E)) 바꾸기 |
| Set E0 | Athena의 방법으로 E₀ 정하기 |
| Peak fit | 정규화된 XANES를 계단과 피크의 합으로 맞추기 |
| Data watcher | 측정 중인 폴더를 지켜보다 끝난 스캔을 차례로 불러오기 |
| Group values | 그룹마다의 E₀, 흡수단 높이, 에너지 이동, 화이트라인 위치 표와 추세 그래프 |
| Wavelet transform | χ(k)의 \|W(k,R)\| 웨이블릿 맵 (2D 또는 3D) |
| k ↔ E conversion | k와 에너지 환산 |
| LCF | 표준 스펙트럼의 선형 결합 피팅, 체크한 그룹 연속 맞춤 |
| PCA | 주성분 분석 |
| Extract XAS measured time | 시간 분해 파일들의 측정 시각 표 |
| In-situ map | 10장의 맵 창 |
| Plot Sites | feff.inp 클러스터 3D 보기 |

LCF, PCA, MBACK, 피크 맞춤, wavelet 결과는 계산에 쓴 group이 바뀌거나 지워져도
남습니다. 그 group의 이름이 결과 위에 주황색으로 표시되고 저장 파일에도 적힙니다
(wavelet 파일에는 이름 없이 바뀌었다는 표시만).
새 데이터의 결과를 보려면 다시 계산하세요. PCA는 다시 학습해야 **Fit unknown**을
쓸 수 있습니다.

PCA의 E range는 직접 고치기 전에는 첫 학습 스펙트럼의 E₀ − 20 eV부터 E₀ + 80 eV까지이며
(Athena의 기본값), 그 스펙트럼이 측정된 범위를 벗어나지 않습니다. 직접 입력한 끝값은
학습 스펙트럼을 바꿔도 그대로 남습니다. LCF처럼 모든 학습 스펙트럼이 측정된
에너지만 쓰고, 범위가 좁아지면 어느 스펙트럼 때문인지 알려 줍니다. **Fit unknown**도
그 스펙트럼이 측정된 에너지에서만 맞춥니다. 체크했지만 정규화되지 않아 학습에서
빠진 스펙트럼은 이름을 알려 줍니다.

**Wavelet transform** 창에서 **Compute**를 누르면 결과 위에 **2D map** /
**3D surface** 단추가 생깁니다. 3D surface는 k, R을 바닥에, |W|를 높이와 색으로
그리며, 마우스 조작은 Plot Data의 3D와 같습니다. χ(k)의 k 간격이 고르지 않으면
0.05 Å⁻¹ 간격으로 보간해 계산하고 창에 그렇게 적습니다.

**Periodic table** 메뉴는 원소를 누르면 질량, 밀도, 흡수단, 형광선 에너지를 보여
줍니다.

### Athena의 그룹 도구

아래 여덟 창은 Athena(Demeter)가 하는 계산을 그대로 따릅니다. 새로 만든 그룹은
그룹 목록 끝에 붙고 현재 그룹이 됩니다. 새 그룹은 원래 그룹(병합에서는 표준)의
설정으로 계산되고, 그런 설정이 없으면 Autobk 탭의 값을 씁니다.

**Merge**는 체크한 스캔을 표준(첫 스캔, 바꿀 수 있음)의 에너지 격자에서
평균합니다. μ(E), 정규화된 μ(E), χ(k) 가운데 하나를 고르고, 가중치는 Athena처럼
각 스캔의 importance(Athena 프로젝트에 적힌 값으로, rebin·merge로 만든 그룹은
원본의 값을 이어받으며, 없으면 1) 또는 edge step 비례로
줍니다. 평균에는 스캔 사이의 표준편차가 함께 저장되어 그래프에
±σ로 그려지고, Athena 프로젝트로 저장하면 그대로 남습니다. 표준보다 10점 넘게
짧은 스캔은 빠지고 아래에 이름이 나옵니다. 어느 스캔이든 값이 없는
점은 병합한 그룹에서도 빠지고, 몇 점이 어디서 어느 스캔 때문에 빠졌는지 알려 줍니다. 정규화된 μ(E)의 병합은 Athena처럼
μ(E) 그룹이 되어 다시 정규화됩니다. μ(E)나 정규화된 μ(E)를 병합할 때 표준에 기준
포일이 있으면, 포일이 있는 스캔들의 포일도 같은 방식으로 평균되어 새 그룹에
들어가므로 병합한 그룹도 기준 포일로 정렬할 수 있습니다. 함께 쓸 수 있는 포일이
없으면 그 까닭을 알려 줍니다. χ(k)의 병합에는 포일이
없습니다.

![Merge 창](images/xv-merge.png)

**Align / Calibrate**의 Align은 각 그룹의 dμ/dE를 옮기고 늘려서 표준의
dμ/dE에 맞춥니다. 맞추는 범위(**Fit from … to**, 표준 E₀ 기준, 그래프의 빨간 선)는
Athena와 같은 −20 ~ +50 eV가 기본이고, **Smoothed derivative**(기본 켜짐)는
Athena의 기본값처럼 두 미분을 Savitzky–Golay(31점, 4차)로 평활해서 맞춥니다.
Athena와 달리 범위를 바꿀 수 있습니다. 포일 신호에 시료 흡수단이 섞인 데이터에서는
범위가 시료 흡수단 앞에서 끝나야 포일 정렬이 맞습니다(예: Mn 포일 6539 eV와
시료 흡수단 약 6558 eV가 가까운 BL10C in-situ 데이터는 −20 ~ +10 eV).
**Compare**를 reference로 두면
μ(E) 대신 함께 측정한 기준 포일(ln(IT/I_ref), 또는 Athena의 'Ref …' 레코드)을
맞추고, 그 이동량만큼 데이터를 옮깁니다. 포일은 데이터와 함께 움직입니다.
시료의 흡수단이 화학 상태로 움직여도 단색기 어긋남만 바로잡을 때 씁니다.
기준 포일이 있는 group만 목록에 나옵니다. **Fit shifts**가 이동량과 오차를
표에 채우고, 표의 값은 고칠 수 있으며, **Apply shifts**가 그룹을 옮긴 뒤 그
그룹의 설정으로 다시 계산합니다. Athena처럼 E₀는 설정이 정한 자리에 남습니다.
그래도 다시 맞추면 이미 옮긴 만큼은 세지 않으므로, 이동량은 0에 가깝게 나옵니다.
E₀를 Set E0로 정한 뒤 에너지를 0.5 eV 이상 옮겼다면, 정해 둔 E₀와 이동량, 지금 찾은
흡수단을 함께 알려 주니 E₀를 다시 정하세요. 그 그룹을 고른 다른 도구의 창과
그 그룹으로 만든 새 그룹도 같은 안내를 보여 줍니다. 포일의 E₀라면 지금 찾은 흡수단을
from으로 두고 포일로 Calibrate하세요. 손으로 고른 E₀는 알려 주지 못합니다.
데이터나 표준이 맞추는 범위 안에서 끝나면 실제로 쓴 범위를 표 아래에 주황색으로
알려 줍니다. Calibrate는 그룹의 흡수단 위 한 점(from, 기본은 E₀)을 표의 흡수단 에너지(to)로
옮기고, to를 새 E₀로 삼습니다. to의 기본값은 그 스펙트럼의
흡수단 값이고, 흡수단은 Set E0의 the tabulated value와 같은 방법으로 고릅니다. Compare가
reference이면 포일의 흡수단(from, 기본은 포일에서 찾은 E₀)을 포일 원소의 표
값으로 옮기고 그룹이 함께 움직이며, 그룹의 E₀는 Athena처럼 설정이 정한 자리에
남습니다. from이나 to가 그 스펙트럼(reference이면 포일)이 측정된 범위 밖이면
옮기지 않고 까닭을 알려 줍니다.

![Align 창](images/xv-align.png)

**Difference / Log-ratio**의 Difference는 데이터 − m × 표준을 표준의 에너지에서
구합니다. 형태는 μ(E), 정규화, flatten, 1차·2차 미분 가운데 고르며, 처음에는
flatten입니다. Athena의 정규화 형태가 flatten한 그룹에서는 flatten 값이기
때문입니다. 데이터 E₀ 기준 min ~ max(기본 −20 ~ 30 eV, 빨간 선) 사이의 넓이가
아래에 나오고, 데이터가 표준의 범위를 다 덮지 못하면 실제로 쓴 범위도 함께
나옵니다. **Make group**은 차이를 데이터의 설정과 E₀로 계산한 그룹으로 만듭니다. Athena처럼
μ(E)의 차이는 μ(E) 그룹이 되어 다시 정규화되고, 그 밖의 형태는 이미 정규화된
XANES 그룹이 됩니다.

![Difference 창](images/xv-difference.png)

Log-ratio는 두 그룹의 χ(k)를 표준의 FT 설정으로 변환·역변환한 χ(q)에서
진폭의 로그비와 위상차를 q min ~ q max에서 맞춰, 한 껍질의 cumulant 차이
Δc0, ΔR, Δσ², ΔC3, ΔC4와 오차를 보여 줍니다. 위상이 2π 뛰면 2π jumps로
맞춥니다. 오차를 정할 수 없으면(점이 변수보다 많지 않거나 두 그룹이 똑같을 때) —로
표시합니다. 고른 q 범위에서 χ(q)가 0인 그룹이 있으면 그 이름과 q를 알려 주고
맞추지 않습니다.

![Log-ratio](images/xv-logratio.png)

**Self-absorption**은 형광 데이터를 보정합니다. 시료의 화학식, 흡수 원소와
흡수단(기본값은 Calibrate와 같은 방법으로 정함), 입사·출사 각도를 넣고 **Correct**를 누르면 측정값과
보정값이 겹쳐 나옵니다. **Make group**은 보정 결과를 "SA 그룹이름"으로 만듭니다.

| 방법 | 대상 | 넣는 값 |
| --- | --- | --- |
| Fluo | 평탄화한 정규화 μ(E), 두꺼운 시료 | 화학식, 각도 |
| Booth | χ(k), 두꺼운·얇은 시료 | 화학식, 각도, 밀도, 두께(µm) |
| Tröger | χ(k), 두꺼운 시료 | 화학식, 각도 |
| Atoms | χ(k)의 진폭과 σ² | 화학식 |

Booth는 두께/sin(입사각)이 90 µm보다 작으면 얇은 시료 식을 씁니다. Atoms는
자기흡수, 정규화(McMaster), I0 상자의 σ²를 더한 값으로 보정하고 각각을
보여 줍니다. Fluo의 보정값이 30을 넘으면 화학식이나 각도가 맞지 않을 수
있다는 경고가 나옵니다. 단면적은 xraydb의 Elam 표를 씁니다.

![Self-absorption 창](images/xv-selfabs.png)

**Rebin**은 quick 스캔이나 fly 스캔처럼 고르고 촘촘한 간격으로 잰 μ(E)를
Athena의 세 구간 격자로 다시 나눕니다. 흡수단 아래는 Pre-edge grid(기본 10 eV),
E₀ + Edge region from ~ to(기본 −30 ~ 50 eV, 빨간 선)는 XANES grid(0.5 eV),
그 위는 k로 고른 EXAFS grid(0.05 Å⁻¹) 간격입니다. 각 점은 먼저 이웃 3점으로
평균한 뒤 선형 보간합니다. 격자는 그룹의 E₀(없으면 찾은 값)를 기준으로 하고,
데이터 범위 밖으로는 점을 만들지 않습니다. 원본과 결과가 겹쳐 그려지고 아래에
점의 수가 나옵니다. **Make rebinned group**은 "그룹이름 rebinned" 그룹을 원래
그룹의 설정과 데이터 종류로 계산하되, Athena처럼 E₀는 새로 찾습니다. 에너지 이동은
격자에 반영되어 새 그룹의 이동량은 0이고, I0와 기준 포일도 함께 다시 나눠집니다.
**Rebin N checked group(s)**는 체크한 그룹마다 하나씩 만듭니다.

![Rebin 창](images/xv-rebin.png)

**Data type**은 Athena처럼 그룹의 데이터 종류를 바꿉니다. 대상은 현재 그룹,
체크한 그룹, 모든 그룹 가운데 고르고, 종류는 아래 셋 가운데 고릅니다.
**Change**를 누르면 각 그룹이 새 종류로 자기 설정에 따라 다시 계산됩니다.
다시 계산이 안 되는 그룹은 종류가 그대로 남고 이름이 나옵니다. 이미 그 종류인
그룹도 이름이 나옵니다.

| 종류 | 계산 |
| --- | --- |
| μ(E) | 정규화, 배경 제거, 푸리에 변환 |
| XANES | 정규화만 (χ(k) 없음) |
| norm(E) | 이미 정규화된 데이터: μ(E)를 그대로 정규화 값으로 쓰고 edge step은 1, 배경은 제거 |

종류가 μ(E)가 아닌 그룹은 그룹 목록에서 이름 옆에 종류가 나오고, Autobk 탭의
매개변수 위에도 표시됩니다. XANES 그룹은 Autobk를 돌려도 정규화만 하고 χ 파일을
쓰지 않습니다. 종류는 Athena 프로젝트의 is_xanes, is_nor로 저장되고 읽힙니다.
병합과 자기흡수 보정으로 만든 그룹은 원래 그룹(병합에서는 표준)의 종류를 따릅니다.
원래 그룹의 edge step을 고정했더라도 그 값은 μ(E)의 병합에만 쓰이고, 정규화한
스펙트럼의 병합과 차이, 자기흡수 보정으로 만든 그룹은 자기 edge step을 새로 구합니다.

![Data type 창](images/xv-data-type.png)

**Set E0**는 Athena처럼 E₀를 정합니다. 대상은 현재 그룹, 체크한 그룹, 모든 그룹
가운데 고르고, 방법은 아래 다섯 가운데 고릅니다. **Set**을 누르면 각 그룹이 새
E₀와 자기 설정으로 다시 계산되고, 현재 그룹이면 Autobk 탭의 Eo 칸에 새 값이
들어갑니다(auto는 꺼집니다). E₀를 정할 수 없는 그룹은 그대로 남고 이름과 까닭이
나옵니다. Autobk 탭에서 **Eo** 글자(auto를 끈 경우 값 칸도)를 오른쪽 클릭하면 같은
메뉴로 현재 그룹의 E₀를 정할 수 있습니다.

| 방법 | 계산 |
| --- | --- |
| Larch's default | larch의 find_e0 (평활한 미분이 가장 큰 곳) |
| the tabulated value | 흡수 원소의 표 흡수단 에너지. 흡수단은 E₀에 가장 가까운 K나 L 흡수단을 씁니다. M5는 25 eV 안에 K나 L 흡수단이 없고 더 가까울 때만 씁니다. 다만 드물게 재는 흡수단이면 Athena처럼 바로 옆의 자주 재는 흡수단으로 봅니다(예: 7130 eV는 Nd L1이 아니라 Fe K). Athena 프로젝트에서 읽은 그룹과 그것으로 만든 그룹은 프로젝트에 적힌 원소·흡수단(bkg_z, fft_edge)이 먼저입니다. 적힌 흡수단이 E₀에서 25 eV 안에 있으면 그것을, 아니면 같은 원소의 흡수단 가운데 25 eV 안에 있는 것을 씁니다. E₀에서 25 eV 안에 아무 흡수단도 없으면 E₀가 잘못 잡힌 것으로 보고, 데이터가 적힌 흡수단을 지나면 그것을 씁니다. 고른 에너지가 데이터 범위 밖이면 E₀를 바꾸지 않고 이유를 알려 줍니다 |
| a fraction of the edge step | μ(E)에서 pre-edge 직선을 뺀 값이 edge step의 fraction(기본 0.5)이 되는 곳. E₀를 고정해 다시 정규화하기를 E₀가 1 meV 안으로 움직일 때까지 최대 다섯 번 되풀이합니다 |
| the zero crossing of the second derivative | 지금 E₀에서 가장 가까운, d²μ/dE²의 부호가 바뀌는 곳. 찾는 길에 같은 에너지가 세 번(양 끝에서는 두 번) 이어지면 기울기를 알 수 없으므로 E₀를 바꾸지 않고 그 에너지를 알려 줍니다 |
| the peak of the white line | flatten한 μ(E)의 E₀ 위 최댓값 (Group values의 화이트라인과 같음) |

표 흡수단 방법을 고르면 그룹마다 어느 원소·흡수단의 값을 쓰는지 목록에 나옵니다.

![Set E0 창](images/xv-set-e0.png)

**Peak fit**은 Athena처럼 정규화된 XANES를 계단과 피크의 합으로 맞춥니다. 맞출
데이터는 flattened(기본) 또는 normalized μ(E)이고, 범위는 E₀ 기준 Fit range
from ~ to(기본 −15 ~ 15 eV, 빨간 선)입니다. **Add step**은 Arctan, Error
function, Logistic 계단을, **Add peak**는 Gaussian, Lorentzian, Voigt,
Pseudo-Voigt, Pearson7, Student's t 피크를 더합니다. 모양마다 height, 중심(center
또는 e0), 폭(width 또는 sigma)이 있고, Voigt는 gamma, Pseudo-Voigt는 fraction,
Pearson7은 exponent를 하나 더 가집니다. **fix**를 켠 값은 고정되고, **exclude**를
켠 모양은 맞춤에서 빠집니다. 새 모양은 Athena처럼 높이 1에 중심을 고정한 채
시작하며, 중심은 E₀, 계단의 폭은 흡수단의 코어홀 폭, 피크의 폭은 1 eV입니다.
코어홀 폭은 xraydb의 표를 씁니다(Athena는 자체 표를 씁니다).

폭과 넷째 값은 모양이 곡선이 되는 범위 안에서만 움직입니다. lmfit의 모델과 같은
범위이고, Athena는 제한하지 않습니다. 피크의 폭은 0보다 커야 하고(Student's t는
100까지), 계단의 폭과 Voigt의 gamma는 0 이상, Pseudo-Voigt의 fraction은 0 ~ 1,
Pearson7의 exponent는 0.5보다 크고 100 이하입니다. 시작 값이 이 범위를 벗어나면
어느 값인지 알리고 맞추지 않습니다.

**Fit**은 그룹에 표준편차가 있으면 그것으로 가중한 최소제곱으로 맞추고, 맞춘 값을
각 칸에 다시 써 넣습니다. **Plot sum**은 맞추지 않고 지금 값의 합만 그립니다.
아래에 R-factor, χ², 줄인 χ²와 각 값의 오차가 나오고, 피크의 넓이는 height와
같습니다. **Plot components**와 **Plot residual**은 각 모양과 잔차를 함께
그립니다. **Reset**은 Athena처럼 높이를 각 중심에서의 데이터 값으로, 피크의 폭을
0.5 eV로 되돌리고 중심만 고정합니다. **Fit N checked group(s)**는 체크한 그룹을
차례로 맞추되 앞 그룹의 결과에서 다음 그룹을 시작하고, 그룹마다 R-factor,
줄인 χ², 맞춘 값과 그 오차를 표로 보여 줍니다. 중심이 E₀보다 30 eV 넘게
아래이거나 200 eV 넘게 위이면 Athena처럼 결과 아래에 경고합니다. 고정하지 않은
계단의 폭이 0일 때도 경고합니다. 맞춤을 시작한 값에 대한 경고는
"Starting values:"로 시작합니다. 맞춤이 끝난 값도 살펴, 고정하지 않은 중심이 그
범위를 벗어나거나 폭과 넷째 값이 움직일 수 있는 범위의 끝에 머물면 그룹 이름과
함께 경고합니다. 끝에 닿은 값에는 오차가 없고(보고서에는 "on its bound"), 끝
가까이에 머문 값의 오차는 믿기 어렵습니다. 모양의 값이나 종류를
바꾸면 앞선 맞춤의 경고와 실패 이유는 사라집니다. **Save fit…**은 보고서를
주석으로 단 뒤 에너지, 데이터, 맞춤, 잔차, 모양별 열을 씁니다.

피크 모양은 lmfit의 정의를 따라 넓이가 height인 모양입니다. Demeter의 larch
템플릿은 이 함수들을 예전 larch의 인자 순서로 부르는데, 지금 larch에서는 첫
인자가 넓이라서 이름을 붙여 부르는 쪽을 따랐습니다. Pearson7은 exponent가
0.5이면 모양이 0이 되므로 lmfit처럼 1.5에서 시작합니다.

![Peak fit 창](images/xv-peak-fit.png)

### 측정 중 폴더 감시 (Data watcher)

**Data watcher**는 Athena처럼 측정 중인 폴더를 지켜보다가 끝난 스캔을 하나씩
불러옵니다. 먼저 Open data로 같은 시리즈의 스캔 하나를 열어 열(column)을 정해
두어야 하며, 감시로 불러오는 파일은 모두 그 열 설정으로 읽고 Autobk
탭의 값으로 처리합니다. 설정이 Text files나 Both이면 Open data와 같이 .xmu, χ
파일도 씁니다.

**Folder**와 **File pattern**으로 볼 파일을 정합니다. **File basename**은
"패턴.확장자" 이름(예: sample.001)을, **Wildcard**는 `*`(아무 글자 여럿)와
`?`(아무 글자 하나)로 쓴 이름(예: sample_*.dat)을 찾습니다. **Interval**마다
폴더를 확인하며(기본 120초), **Start**를 누를 때 이미 있던 파일은 건너뜁니다.
다만 그 파일도 감시하는 동안 바뀌면 스캔으로 봅니다. 스캔은 더 새로운 파일이
생기고 지난 확인 뒤로 바뀌지 않았을 때 끝난 것으로 보고 불러오며, **Stop**을
누르면 아직 기다리던 스캔도 모두 불러옵니다. **Stop after**를 0보다 크게 하면 그
수만큼 불러온 뒤 스스로 멈춥니다. 건너뛰었거나 불러오지 못한 스캔은 이유와 함께
로그에 남습니다. **Align each group**을 켜면 불러온
스캔마다 **Align to** 그룹에 정렬합니다. Athena처럼 두 그룹 모두 기준 포일이
있으면 포일로, 아니면 μ(E)로 맞추고, 미분은 평활합니다. 맞추는 범위(**Fit from …
to**)는 Align 창처럼 바꿀 수 있습니다. 스캔이 그 범위 안에서 끝나면 실제로 비교한 범위를
로그에 함께 적습니다. in-situ 시리즈를 μ(E)로 맞추면 시료의
화학적 이동이 지워지므로, 포일이 없는 시리즈는 정렬을 끄는 편이 맞습니다.
**Check now**는 주기를 기다리지 않고 바로 확인합니다. Athena의 정규식
패턴은 없습니다.

![Data watcher 창](images/xv-watcher.png)

### 그룹별 값 표 (Group values)

**Group values**는 Athena의 값 표처럼 그룹마다 E₀, 흡수단 높이(edge step),
에너지 이동과 그 불확도(±), 화이트라인 위치를 한 표로 보여 주고, 아래에 평균과
표준편차(표본 표준편차, 그룹이 둘 이상일 때)를 붙입니다. **Groups**로 체크한
그룹(checked)과 모든 그룹(all) 중에서 고릅니다. 그룹 목록이나 처리 값이 바뀌면
표와 그래프도 바로 따라 바뀝니다.

그래프는 고른 값 하나를 그룹 순서(목록의 0, 1, 2, …)에 따라 그립니다. in-situ
시리즈라면 스캔 번호에 따른 흡수단 위치나 화이트라인의 변화를 한눈에 볼 수
있습니다. 에너지 이동은 불확도를 오차 막대로 함께 그립니다.

에너지 이동의 ±는 그 이동을 정한 정렬(Align 창이나 Data watcher)의 맞춤
불확도입니다. 정렬 값을 손으로 고친 뒤 적용하면 Athena처럼 불확도가 지워지고,
Calibrate는 정해진 만큼만 옮기므로 불확도를 그대로 둡니다. 불확도는 Athena
프로젝트에 함께 저장되고 다시 읽힙니다.

화이트라인은 Athena처럼 E₀ 위에서 μ(E)가 처음 꺾여 내려가는 점을 찾고, 그 앞뒤
6점 사이에서 평탄화한 μ(E)의 최댓값을 0.02 eV 간격으로 찾은 위치입니다. Athena는
이 값을 한 칸(0.02 eV) 낮게 보고하는데(Ifeffit 시절의 1부터 세는 번호가 남은
탓), XAFSView는 최댓값의 위치 그대로 씁니다. χ(k)만 있는 그룹이나 E₀ 위에서
μ(E)가 꺾이지 않는 그룹은 —로 표시하고, 칸에 마우스를 올리면 이유가 보입니다.

**Save…**는 표를 탭으로 나눈 텍스트로 저장하며, 평균과 표준편차는 `#` 주석
줄로 붙습니다. 값이 없는 칸은 `nan`입니다.

![Group values 창](images/xv-group-values.png)

### 선형 결합 맞춤 (LCF)

**LCF**는 한 스펙트럼(Target)을 표준 스펙트럼(Standards)의 가중합으로 맞춥니다.
정규화(norm)나 평탄화(flat) μ(E) 가운데 하나를 고르고, **E range**로 맞출 범위를
정합니다. Target을 고르면 Athena의 기본값인 E₀ − 20 eV부터 E₀ + 30 eV까지로 채워지고,
Target이 측정된 범위를 벗어나는 끝은 측정된 끝에 맞춰집니다. 직접 고치지 않은 끝값은
Target의 E₀가 바뀌면 따라 바뀌고, 직접 입력한 끝값은 다른 Target을 고르면 새 기본값으로
다시 채워집니다. 계산은 larch의
`lincombo_fit`을 따르고, 가중치의 합은 항상 1입니다.

맞춤에는 Target과 표준이 모두 측정된 에너지만 씁니다. 그래서 E range보다 좁아지면
실제로 쓴 범위와 거기서 끝나는 스펙트럼의 이름을 알려 줍니다. larch는 짧은
스펙트럼의 끝 너머를 외삽해서 쓰므로, 이런 경우에는 결과가 다릅니다.

**Weights between 0 and 1**(기본으로 켜짐)은 Athena의 기본값처럼 모든 가중치를
0과 1 사이로 묶습니다. 가중치는 시작값에서 찾아 나가지 않고 가장 잘 맞는 답을 바로
풀므로, 표준이 여럿이어도 중간에 멈추지 않습니다. 마지막 표준의 가중치도 똑같이
0~1로 묶고 합은 1로 지키므로, 표준을 넣는 순서가 달라도 결과는 같습니다. larch는
마지막 가중치(1 − 나머지의 합)를 0~1로 잘라 합이 1을 넘을 수 있고, Athena는 마지막
가중치를 묶지 않아 음수가 나올 수 있습니다. 끄면 가중치가 음수나 1보다 큰 값도 가질
수 있습니다. 같은 표준을 두 번 넣으면 가중치를 나누어 갖고 ±는 나오지 않습니다.

결과 표의 가중치 옆 ±는 맞춤의 불확도(lmfit의 표준오차)입니다. 0이나 1에 붙은
가중치는 경계에 닿은 것이라 ± 대신 "(on its bound)"가 나옵니다. 다른 가중치의 ±는
경계에 닿은 가중치도 자유롭게 움직인다고 보고 구한 값입니다.

**Fit N checked group(s) in turn**은 Athena의 LCF sequence처럼 그룹 목록에서
체크한 그룹을 하나씩 같은 표준, 같은 범위로 따로 맞춥니다. 표준으로 쓴 그룹도
체크되어 있으면 함께 맞춥니다(자기 자신의 가중치가 1). E range가 비어 있으면
(Target을 고르지 않았으면) 먼저 범위를 정해야 합니다. 맞춘 뒤 그래프는 표준마다
가중치를 그룹 순서에 따라 오차 막대와 함께 그리고, 아래 표는 그룹마다 가중치 ±
불확도, 합, R-factor, reduced χ²와 실제로 쓴 E range를 보여 줍니다. **Show: fit /
series**로 단일 맞춤과 연속 맞춤 결과 사이를 오가고, **Save series…**는 표를 탭으로 나눈
텍스트로 저장합니다. 가중치가 0이나 1에
걸렸거나 맞춤이 오차를 주지 못하면 오차 칸은 NaN입니다.

![LCF 연속 맞춤](images/xv-lcf-series.png)

## 12. 설정

![Settings 메뉴](images/xv-settings-menu.png)

- **Font size** 슬라이더와 **Toggle dark / light**(어두운·밝은 테마). 글꼴, 테마,
  작업 폴더, 창 크기는 저장되어 다음 실행 때 복원됩니다.
- **Keep the work as**: 작업을 무엇으로 남길지 고릅니다. **HDF5 project**(처음
  설정)는 실행할 때 텍스트 파일을 쓰지 않고 작업은 프로젝트로 저장합니다. **Text
  files**는 실행할 때마다 결과 파일을 폴더에 쓰고, **Both**는 둘 다 합니다. 설정을
  바꿔도 이미 있는 파일은 쓰거나 지우지 않습니다. 고른 값은 다음 실행 때도
  유지됩니다.
- **MCP server**: 체크하면 `localhost:8787`에 제어 서버가 열립니다. Claude Code 같은
  AI 에이전트가 이 서버로 데이터 열기, 파라미터 설정, AUTOBK, 피팅, 화면 캡처를
  대신 할 수 있습니다. 실행 시 `xafsview --mcp [포트]`로도 켤 수 있습니다. 이
  설정만은 실행할 때마다 다시 켭니다. 그룹은 이름으로 지정하며, 같은 이름의 그룹이
  여럿이면 `get_results`가 보여 주는 번호를 숫자로 적습니다.

## 13. 출력 파일 이름

Text files나 Both 설정에서 저절로, 또는 **File → Write text files**로 쓰는
파일입니다. group 이름이 `NAME_000`일 때:

| 파일 | 내용 |
| --- | --- |
| `NAME_000.xmu` | μ(E) |
| `NAME_000k.chi`, `NAME_000r.chi` | χ(k), χ(R) |
| `NAME_000e.bkg`, `NAME_000k.bkg` | 배경 (E 축, k 축) |
| `NAME_000k.dat`, `NAME_000r.dat`, `NAME_000q.dat` | 피팅에 쓴 데이터 변환 |
| `NAME_000k.fit`, `NAME_000r.fit`, `NAME_000q.fit` | 피팅 모델 |

같은 이름의 group이 여럿이면 두 번째부터 이름 뒤에 `_2`, `_3`이 붙습니다.
폴더에 같은 이름의 다른 파일이 있어도 덮어쓰지 않고 이름 뒤에 번호를 붙입니다.
빈 파일은 없는 것으로 보고 그 이름을 씁니다.
같은 원본의 같은 group이 전에 저장한 파일만 새 결과로 바뀝니다.
한 group의 파일은 모두 저장되거나 하나도 저장되지 않습니다. 그중 하나를 쓸 수 없으면
전에 저장한 파일을 그대로 두고, 어느 파일 때문인지 알려 줍니다.

병합, 차이, rebin, 자기흡수 보정으로 만든 그룹의 파일 머리글에는 원본 파일 대신
무엇으로 만들었는지(예: "merge of a, b, c")가 적히고, Athena 프로젝트로 저장해도 이
내용이 남습니다. 이런 그룹은 원본 파일이 없으므로, 프로그램을 켜 둔 동안 바로 그
그룹이 저장한 파일만 새 결과로 바뀝니다. 그룹을 지우고 다시 만들었거나 프로그램을
다시 켰으면 전에 저장한 파일은 그대로 두고 다음 번호를 붙입니다.

모두 탭으로 구분된 텍스트라 Origin이나 Excel에서 바로 열립니다.
