# 提交前隐私检查

在包含 `frontend/` 和 `backend/` 的仓库根目录执行一次 `python scripts/check_privacy.py --install`。需要 Git 和 Python 3.10 或更高版本，Linux / WSL 可将 `python` 换成 `python3`。无需安装额外依赖。

安装仅写入本地 `pre-commit` 钩子。已有其他钩子或设置了 `core.hooksPath` 时，安装会停止并保留原配置。使用自管的 Shell 钩子时，可在其中加入 `python3 scripts/check_privacy.py --staged || exit 1`，保留其余检查。使用钩子管理工具时，请在其配置中注册同一命令，禁用自动附加文件名。

| 命令 | 检查范围 |
| --- | --- |
| `python scripts/check_privacy.py` | 默认与 `--staged` 相同，检查本次暂存的完整文件 |
| `python scripts/check_privacy.py --all` | 检查当前 Git 索引中的全部文件 |
| `python -B scripts/check_privacy_test.py` | 在临时仓库和独立索引中执行回归测试，需要 Git 2.36 或更高版本 |

同一仓库切换到旧分支后，本地钩子仍然生效。若该分支缺少检查脚本，提交会暂停并提示先恢复脚本。其他克隆需要单独安装。仓库的 CI 在推送和 PR 时运行 `--all` 和回归测试。CI 在推送后运行，无法阻止内容上传。

脚本检查敏感文件名、个人绝对路径、私钥标记、常见令牌、带密码的数据库连接地址和硬编码密钥。模板及唯一允许的测试环境文件 `backend/.env.test` 仍会检查内容。报告只显示仓库内路径、适用的行号和类别。请把个人记录移出仓库，用环境变量或示例占位符代替实际配置，修正后重新暂存。已经泄露的凭据应立即撤销或轮换。

从旧后端原地升级时，先按[复用旧开发数据](development.md#复用旧开发数据)核对旧目录。根目录和 `backend/` 下的上传、资料、归档缓存、备份、日志、静态收集目录和资料索引均有路径检查。除 `frontend/` 外，Git 忽略规则和隐私检查覆盖所有层级的 ZIP 文件，扩展名不区分大小写。即使使用 `git add -f` 暂存二进制文件，检查仍会拒绝上述路径。`backend/media/` 只允许 `uploads/` 下已跟踪的两个默认头像路径。自定义头像模板留在本地 `media/default_file/`，内置模板位于 `backend/common/default_avatars/`。

检查直接读取 Git 索引，未暂存的改动和历史提交都不在范围内。二进制文件只检查文件名。规则无法识别所有敏感信息，本机钩子也可以被跳过，提交前仍请自行复核内容。
