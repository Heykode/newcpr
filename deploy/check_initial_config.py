"""Read-only preflight for first installation from the bundled Compose template."""

from pathlib import Path
import re
import sys
import unicodedata

import yaml


def matches_template(value, example, path=()):
    if isinstance(example, dict):
        return isinstance(value, dict) and all(
            key in value and matches_template(value[key], child, (*path, key))
            for key, child in example.items()
        )
    if isinstance(example, list):
        return isinstance(value, list) and len(value) >= len(example)
    if example is None or (value is None and path == ("openai", "wire_profile", "residency")):
        return True
    return type(value) is type(example)


def check(draft):
    try:
        template = yaml.safe_load(Path(__file__).with_name("config.example.yaml").read_text(encoding="utf-8"))
        config = yaml.safe_load(draft.read_text(encoding="utf-8"))
        if not matches_template(config, template) or config["schema_version"] != 1:
            return "请检查配置版本和模板完整性"
        admin = config["admin"]["default_password"]
        postgres, redis = (config["store"][key]["password"] for key in ("database", "redis"))
        services = config["services"]
        pg_env = services["postgres-credentials"]["environment"]
        cache = services["redis-credentials"]
    except (OSError, UnicodeError, yaml.YAMLError, KeyError, TypeError, RecursionError):
        return "请检查配置格式和密码字段"
    if not all(re.fullmatch(r"[0-9a-fA-F]{48}", p) for p in (postgres, redis)):
        return "数据库和 Redis 密码必须分别为 48 个十六进制字符"
    if (len(admin.strip()) < 12 or "$" in admin or admin.strip().lower() == "codex-proxy-rs"
            or any(unicodedata.category(c) == "Cc" for c in admin)):
        return "请检查初始管理员密码"
    if (pg_env["POSTGRES_PASSWORD"] != postgres
            or cache["command"] != ["redis-server", "--appendonly", "yes", "--requirepass", redis]
            or cache["healthcheck"]["test"] != ["CMD", "redis-cli", "--no-auth-warning", "-a", redis, "ping"]):
        return "请检查 Compose 凭据桥接区及其密码引用"
    return None


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("请指定首装配置草稿")
    sys.exit(check(Path(sys.argv[1])))
