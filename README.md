# Litrity Studio

라이트리티 개발 환경을 설치하려면 운영체제와 CPU에 맞는 Studio와 라이트리티 컴파일러가 필요합니다. VM 환경은 두 실행 파일만으로 준비할 수 있습니다.

## 설치와 실행

1. 배포본을 쓰기 가능한 폴더에 압축 해제합니다. 소스만 있다면 먼저 [소스에서 빌드](#소스에서-빌드)합니다.
2. Studio 실행 파일 옆의 `Compiler` 폴더에 컴파일러가 있는지 확인합니다. Linux와 macOS에서는 두 파일에 실행 권한을 부여합니다.
3. Studio를 열고 **설정 → 컴파일러**에서 연결 상태를 확인합니다. 별도로 설치했다면 **폴더 선택**으로 컴파일러가 있는 폴더를 지정합니다.

| 운영체제 | Studio 실행 파일 | 컴파일러 기본 위치 |
| --- | --- | --- |
| Windows | `LitrityStudio.exe` | `Compiler/litrityc.exe` |
| Linux · macOS | `LitrityStudio` | `Compiler/litrityc` |

컴파일러를 업데이트할 때는 같은 위치의 파일을 호환되는 새 버전으로 교체하세요. Studio가 자동으로 다시 연결합니다.

**Native 빌드 환경**이 필요하면 C++23 도구 체인과 SDK, CMake 3.28 이상, Ninja를 추가로 설치합니다.

## 소스에서 빌드

Rust stable과 Cargo를 설치한 다음 운영체제에 맞는 도구를 준비합니다.

- Windows에서는 MSVC 빌드 도구와 Windows SDK가 필요합니다.
- Linux에서는 X11 또는 Wayland, Fontconfig, FreeType, XKB와 Vulkan이 필요합니다.
- macOS에서는 Xcode 개발 도구가 필요합니다.

`vendor/`와 `Cargo.lock`이 있는 저장소 루트에서 `cargo build --release --locked`를 실행합니다. Studio는 `target/release/`에 생성됩니다. 라이트리티 컴파일러는 별도로 설치합니다.

## 외부 코드와 라이선스

배포할 때 아래 고지를 함께 포함하세요.

- [Lucide · Feather](LICENSE-LUCIDE)
- GPUI Base · [Apache 2.0](vendor/gpui-base/LICENSE-APACHE) · [편집기 변경 고지](vendor/gpui-base/LITRITY-CHANGES.md)
- Linux X11용 zed-xim · [MIT](vendor/zed-xim/LICENSE) · [입력기 변경 고지](vendor/zed-xim/STUDIO.md)
