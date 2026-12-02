# -*- coding: utf-8 -*-
"""
Wox 插件的 Python 基类 —— OmniLaunch 内置版本。

## 为什么需要内置

绝大多数 Wox 插件(`main.py` 第一行都是 `from wox import Wox`)都**不打包**
`wox.py`,它们依赖 Wox 主程序自带的 Python 环境把 `wox.py` 放进 sys.path。

用户直接从 GitHub 下载插件目录丢进来时,`import wox` 会失败:
    ModuleNotFoundError: No module named 'wox'

所以 OmniLaunch 在启动插件时把这个文件所在目录加入 `PYTHONPATH`,
插件就能原样运行,**不需要改任何插件代码**。

## 协议

Wox 主程序调用插件的方式(官方实现):
    python main.py '{"method":"query","parameters":["关键词"],"proxy":{}}'

插件从 `sys.argv[1]` 读 JSON,反射调用同名方法,把结果 print 成
`{"result": [...]}` 到 stdout,然后进程退出。

不是 stdin 流式 —— 这一点很容易搞错。
"""

from __future__ import print_function

import json
import sys
import inspect


class Wox(object):
    """
    Wox Python 插件基类。

    子类必须实现 `query(self, query)`。可选 `context_menu(self, data)`。

    实例化时(`Main()`)即开始处理请求 —— 这是 Wox 的约定:
    插件最后一行总是 `Main()`,没有主循环。
    """

    def __init__(self):
        # 兼容两种情况:
        # 1. Wox 传单个 argv 参数(官方实现,OmniLaunch 也用这个)
        # 2. 从 stdin 读(某些移植版)
        raw = None
        if len(sys.argv) > 1:
            raw = sys.argv[1]
        elif not sys.stdin.isatty():
            raw = sys.stdin.read()

        if not raw:
            print(json.dumps({"result": []}))
            return

        try:
            rpc_request = json.loads(raw)
        except ValueError:
            print(json.dumps({"result": []}))
            return

        self.proxy = rpc_request.get("proxy", {})
        method_name = rpc_request.get("method", "query")
        parameters = rpc_request.get("parameters") or []

        # 反射调用。用 getattr 而不是 inspect.getmembers:
        # 后者会列出所有方法,遇到同名属性会报错。
        method = getattr(self, method_name, None)
        if method is None:
            print(json.dumps({"result": []}))
            return

        try:
            results = method(*parameters)
        except Exception as e:  # noqa: BLE001
            # 插件异常不该让主程序崩,也不该吞掉 —— 输出一条可读的错误
            results = [{
                "Title": "插件执行出错",
                "SubTitle": "{}: {}".format(type(e).__name__, e),
                "IcoPath": "",
            }]

        # 只有 query 会把结果返回给 UI。
        # action 类方法靠 WoxAPI 打印自己需要的指令,
        # 但仍然回一个空 result 避免主程序等待。
        if results is None:
            results = []
        print(json.dumps({"result": results}, ensure_ascii=False))

    def query(self, query):
        """子类必须重写。"""
        return []

    def context_menu(self, data):
        """可选的右键菜单条目。"""
        return []

    def debug(self, msg):
        """打印调试信息后立即退出(与官方行为一致)。"""
        print("DEBUG:{}".format(msg))
        sys.exit(0)


class WoxAPI(object):
    """
    调用 Wox(这里是 OmniLaunch)的公共能力。

    实现方式:往 stdout 打一行 JSON,**格式与 Wox 主程序约定的一致**。
    OmniLaunch 的插件宿主会解析这些行。
    """

    @classmethod
    def _emit(cls, method, parameters):
        print(json.dumps({
            "method": method,
            "parameters": parameters,
        }, ensure_ascii=False))
        sys.stdout.flush()

    @classmethod
    def change_query(cls, query, requery=False):
        cls._emit("Wox.ChangeQuery", [query, requery])

    @classmethod
    def shell_run(cls, cmd):
        cls._emit("Wox.ShellRun", [cmd])

    @classmethod
    def close_app(cls):
        cls._emit("Wox.CloseApp", [])

    @classmethod
    def hide_app(cls):
        cls._emit("Wox.HideApp", [])

    @classmethod
    def show_app(cls):
        cls._emit("Wox.ShowApp", [])

    @classmethod
    def show_msg(cls, title, sub_title, ico_path=""):
        cls._emit("Wox.ShowMsg", [title, sub_title, ico_path])

    @classmethod
    def open_setting_dialog(cls):
        cls._emit("Wox.OpenSettingDialog", [])

    @classmethod
    def start_loadingbar(cls):
        cls._emit("Wox.StartLoadingBar", [])

    @classmethod
    def stop_loadingbar(cls):
        cls._emit("Wox.StopLoadingBar", [])

    @classmethod
    def reload_plugins(cls):
        cls._emit("Wox.ReloadPlugins", [])

    @classmethod
    def open_url(cls, url):
        """打开网址。Wox 里叫 openUrl,这里同时提供两种写法。"""
        cls._emit("Wox.OpenUrl", [url])


# ---------------------------------------------------------------------------
# 兼容性补丁:修正插件的 URL 双重编码
# ---------------------------------------------------------------------------
#
# ## 问题
#
# 很多 Wox 插件这样写请求:
#
#     payload = {'q': parse.quote(text), ...}      # 手动编码一次
#     requests.get(url, params=payload)            # requests 又编码一次
#
# 英文看不出来(quote("hello") == "hello"),但**任何中文/日文/emoji
# 都会炸**:`测试` → `%E6%B5%8B%E8%AF%95` → `%25E6%25B5...`,
# 服务端按双重编码后的值算签名,必然对不上。
#
# 有道翻译插件的表现是:输入中文返回 `errorCode: 202`(签名检验失败),
# 而英文正常。用户完全看不出原因 —— 会以为密钥配错了。
#
# ## 实测验证
#
#     q=测试      (编码 1 次) → errorCode=0,   translation=['Test']
#     q=%E6%B5... (编码 2 次) → errorCode=202, translation=None
#
# ## 处理方式
#
# 在运行时里包一层 requests.get/requests.post:对 params/data 中
# **看起来被百分号编码过**的字符串值,先 unquote 一次。
# 插件代码一行都不用改;没手动编码的插件也不受影响 ——
# 判据是"值里含 %XX 转义",纯文本不会命中。
#
# 不 import requests 失败就跳过:插件不一定装了它。

def _wox_fix_encoded(v):
    """
    含百分号编码的字符串解一层。非字符串原样返回。

    单独提成模块级函数:补丁和测试都用它,避免逻辑两份。
    """
    import re
    from urllib.parse import unquote

    if not isinstance(v, str):
        return v
    # 必须真的含 %XX 转义才动手 —— 纯文本不该被改
    if not re.search(r"%[0-9A-Fa-f]{2}", v):
        return v
    try:
        return unquote(v)
    except Exception:
        return v


def _install_double_encoding_guard():
    try:
        import requests
    except ImportError:
        return

    fix_value = _wox_fix_encoded

    def fix_mapping(obj):
        """params/data 可能是 dict 或 list of pairs。"""
        if isinstance(obj, dict):
            return {k: fix_value(v) for k, v in obj.items()}
        if isinstance(obj, list):
            out = []
            for item in obj:
                if isinstance(item, (tuple, list)) and len(item) == 2:
                    out.append((item[0], fix_value(item[1])))
                else:
                    out.append(item)
            return out
        return obj

    _orig_get = requests.get
    _orig_post = requests.post

    def get(url, *args, **kwargs):
        if "params" in kwargs:
            kwargs["params"] = fix_mapping(kwargs["params"])
        return _orig_get(url, *args, **kwargs)

    def post(url, *args, **kwargs):
        if "data" in kwargs:
            kwargs["data"] = fix_mapping(kwargs["data"])
        if "params" in kwargs:
            kwargs["params"] = fix_mapping(kwargs["params"])
        return _orig_post(url, *args, **kwargs)

    requests.get = get
    requests.post = post


_install_double_encoding_guard()
