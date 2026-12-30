#!/bin/zsh
# 本机开发签名只保存公开证书指纹。私钥交由登录钥匙串和 codesign 管理。
# 由 build.sh / install.sh 加载，也可在命令行直接执行 enable 或 status。
dogo_signing_file="$HOME/Library/Application Support/DogO-Build/apple-development"
dogo_development_cert=""

dogo_development_fingerprints() {
    /usr/bin/awk 'length($2)==40 && $2 ~ /^[[:xdigit:]]+$/ && $3=="\"Apple" && $4=="Development:" {print toupper($2)}' |
    /usr/bin/sort -u
}

dogo_development_identities() {
  /usr/bin/security find-identity -v -p codesigning | dogo_development_fingerprints
}

dogo_save_signer() {
  local folder="${dogo_signing_file:h}" tmp
  [[ ! -L "$folder" && ! -L "$dogo_signing_file" ]] || { echo "签名配置不能是符号链接" >&2; return 1; }
  mkdir -p -m 700 "$folder" || return 1
  tmp=$(mktemp "$folder/.signing.XXXXXXXX") || return 1
  print -r -- "$1" > "$tmp" && mv -f "$tmp" "$dogo_signing_file" || { rm -f "$tmp"; return 1; }
}

# auto 只在首次绑定时使用。一旦固定，证书不存在或过期均停止，不选别的身份。
dogo_resolve_signer() {
  local wanted ids
  local -a available
  dogo_development_cert=""
  if [[ -n "${1:-}" ]]; then
    wanted="$1"
  elif [[ -L "$dogo_signing_file" ]]; then
    echo "签名配置不能是符号链接" >&2
    return 1
  elif [[ -f "$dogo_signing_file" ]]; then
    wanted=$(<"$dogo_signing_file") || return 1
  elif [[ -e "$dogo_signing_file" ]]; then
    echo "签名配置应为文件" >&2
    return 1
  else
    return 0
  fi
  ids=$(dogo_development_identities) || return 1
  available=("${(@f)ids}")
  if [[ "$wanted" == auto ]]; then
    if [[ -z "$ids" ]]; then
      echo "缺少 Apple Development 签名身份。请在 Xcode 的设置 → Apple 账户 → 管理证书中创建，或导入带私钥的签名身份。" >&2
      return 1
    fi
    if (( $#available != 1 )); then
      echo "存在多个 Apple Development 身份。运行 security find-identity -v -p codesigning 查看，再用 zsh apps/desktop/local-signing.zsh enable <指纹> 选择。" >&2
      return 1
    fi
    wanted="$available[1]"
  fi
  wanted="${(U)wanted}"
  if [[ ! "$wanted" =~ '^[A-F0-9]{40}$' ]] || (( ! ${available[(Ie)$wanted]} )); then
    echo "指定的 Apple Development 身份无效、已过期或缺少私钥，已停止。请检查登录钥匙串或重新指定证书指纹。" >&2
    return 1
  fi
  dogo_development_cert="$wanted"
}

# 将第一次成功签名时使用的身份固定下来。安装器仍会在替换应用前独立核对。
dogo_verify_development() {
  local app="$1" requirement exe
  [[ -n "$dogo_development_cert" ]] || return 0
  requirement="anchor apple generic and certificate leaf = H\"$dogo_development_cert\""
  for exe in "$app" "$app/Contents/MacOS/dogoharness" "$app/Contents/MacOS/cua-guard" "$app/Contents/MacOS/CitrusVoice"; do
    [[ "$exe" == "$app" || "$exe" == */dogoharness || -e "$exe" ]] || continue
    /usr/bin/codesign --verify --strict -R="$requirement" "$exe" || {
      echo "签名与本机绑定的 Apple Development 证书不符，请重新构建。" >&2
      return 1
    }
  done
  if [[ "$(<"$dogo_signing_file")" == auto ]]; then
    dogo_save_signer "$dogo_development_cert" || return 1
  fi
}

if [[ "$ZSH_EVAL_CONTEXT" == toplevel ]]; then
  set -euo pipefail
  case "${1:-status}" in
    enable)
      if [[ $# == 2 ]]; then
        [[ -n "$2" && "$2" != auto ]] || exit 1
        dogo_resolve_signer "$2"
        dogo_save_signer "$dogo_development_cert"
      elif [[ $# == 1 ]]; then
        # 没有证书时记住本机选择，下次本地构建会再次查找，绝不退回临时签名。
        if [[ ! -e "$dogo_signing_file" ]]; then dogo_save_signer auto; fi
        dogo_resolve_signer
        dogo_save_signer "$dogo_development_cert"
      else
        exit 1
      fi
      ;;
    status) dogo_resolve_signer ;;
    *) echo "用法：zsh apps/desktop/local-signing.zsh [status | enable [证书指纹]]" >&2; exit 1 ;;
  esac
  if [[ -n "$dogo_development_cert" ]]; then
    echo "本机开发签名 Apple Development ($dogo_development_cert)"
  else
    echo "本机尚未配置开发签名。"
  fi
fi
