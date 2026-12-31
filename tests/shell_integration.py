#!/usr/bin/env python3
"""Tests of the snippets in real shells on a PTY, with an empty HOME and a clean environment."""
import fcntl, glob, os, pty, re, select, shlex, shutil, signal, struct, tempfile, termios, time, unittest

HERE = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "share", "shell-integration")
MARK = re.compile(rb"\x1b\]133;([^\x07]*)\x07")
B = b"\x1b]133;B\x07"
PREEXEC = "/usr/share/ghostty/shell-integration/bash/bash-preexec.sh"


class Shell:
    def __init__(self, argv, rc, rcname, env):
        self.home = tempfile.mkdtemp(prefix="multi-term-shell-")
        with open(os.path.join(self.home, rcname), "w") as f:
            f.write(rc)
        xdg = {f"XDG_{name}_HOME": os.path.join(self.home, "." + name.lower())
               for name in ("CONFIG", "CACHE", "DATA", "STATE")}
        base = {**xdg, "HOME": self.home, "ZDOTDIR": self.home, "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8",
                "TERM": "xterm-256color", "TERM_PROGRAM": "multi-term"}
        base.update(env)
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 100, 0, 0))
            os.chdir(self.home)
            os.execve(argv[0], argv, base)

    def read(self, until, count=1, timeout=8):
        """Read until the pattern was seen, and everything that follows right away."""
        until = until.encode() if isinstance(until, str) else until
        data, end = b"", time.monotonic() + timeout
        while time.monotonic() < end:
            done = len(re.findall(until, data)) >= count
            if not select.select([self.fd], [], [], 0.08 if done else 0.3)[0]:
                if done:
                    return data
                continue
            try:
                data += os.read(self.fd, 65536)
            except OSError:
                break
        raise AssertionError(f"{until!r} x{count} not found in {data!r}")

    def run(self, line, until=B, count=1):
        os.write(self.fd, line.encode() + b"\r")
        return self.read(until, count)

    def close(self):
        os.kill(self.pid, signal.SIGKILL)
        os.waitpid(self.pid, 0)
        os.close(self.fd)
        shutil.rmtree(self.home)


def marks(data):
    return " ".join(m.decode() for m in MARK.findall(data))


def output(data):
    """What is between the first C and the next D."""
    return re.search(rb"\x1b\]133;C\x07(.*?)\x1b\]133;D", data, re.S)[1].replace(b"\r", b"").decode()


class Common:
    idle = "A B"  # Marks after something that is not a command.
    start = None  # Typed first, if the shell does not read the startup file by itself.

    def shell(self, before="", after="", env=None, snippet=None, wait=B):
        source = f"source {shlex.quote(snippet or self.snippet)}\n"
        s = Shell(self.argv, self.quiet + before + "\n" + source + after + "\n", self.rcname, env or {})
        self.addCleanup(s.close)
        if self.start:
            s.read("[%$#] $")
            os.write(s.fd, self.start.encode() + b"\r")
        s.first = s.read(wait)
        return s

    def test_cycle_and_status(self):
        s = self.shell()
        self.assertEqual(marks(s.first).replace("D;0 ", ""), "A B")
        for line, code, out in [("echo hi", 0, "hi\n"), ("false", 1, ""), ("(exit 42)", 42, ""),
                                ("printf x", 0, "x")]:
            data = s.run(line)
            self.assertEqual(marks(data), f"C D;{code} A B", line)
            self.assertEqual(output(data), out)
        s.run("(exit 7)")
        self.assertIn("st=7.", output(s.run("echo st=$?.")))

    def test_not_a_command(self):
        s = self.shell()
        self.assertRegex(marks(s.run("")), f"^{self.idle}$")
        os.write(s.fd, b"abc\x03")
        self.assertRegex(marks(s.read(B)), f"^{self.idle}$")
        self.assertRegex(marks(s.run(")")), f"^{self.idle}$")
        self.assertEqual(marks(s.run("true")), "C D;0 A B")

    def test_multiline(self):
        s = self.shell("PS2='more> '")
        self.assertEqual(marks(s.run("for i in 1 2; do", "more> |for> ")), "")
        self.assertEqual(marks(s.run("echo $i", "more> |for> ")), "")
        data = s.run("done")
        self.assertEqual((marks(data), output(data)), ("C D;0 A B", "1\n2\n"))

    def test_redraw_keeps_the_mark(self):
        s = self.shell(self.two_lines)
        os.write(s.fd, b"abc\x0c")
        self.assertIn("A", marks(s.read(rb"\x1b\[2?J")).split())

    def test_sourcing_again(self):
        source = f"source {shlex.quote(self.snippet)}"
        s = self.shell(after=source)
        s.run(f"{source}; {source}")
        self.assertEqual(marks(s.run("true")), "C D;0 A B")

    def test_inactive(self):
        for env in [{"TERM_PROGRAM": "other"}, {"TERM_PROGRAM": ""}, {"TERM": "dumb"},
                    {"TMUX": "/tmp/x,1,0"}, {"STY": "1.pts-0"}]:
            s = self.shell(env=env, wait="[$] ")
            s.run("echo a", "[$] ")
            data = s.run(self.dump, "END")
            self.assertEqual(marks(s.first + data), "")
            self.assertNotIn(b"__multi_term_", data)

    def test_no_command_text_in_marks(self):
        s = self.shell()
        data = s.run("echo secret; false")
        self.assertEqual(MARK.findall(data), [b"C", b"D;1", b"A", b"B"])
        self.assertNotIn(b"\x1b]7;", s.first + data)


@unittest.skipUnless(os.path.exists("/usr/bin/bash"), "no bash")
class Bash(Common, unittest.TestCase):
    snippet = f"{HERE}/multi-term.bash"
    idle = r"D;\d+ A B"
    argv = ["/usr/bin/bash", "--noprofile", "--rcfile", ".rc", "-i"]
    rcname = ".rc"
    quiet = "unset PROMPT_COMMAND PS0; PS1='$ '\nbind 'set enable-bracketed-paste off'\n"
    two_lines = r"PS1='\w\n$ '"
    dump = "declare -p PS1 PROMPT_COMMAND; declare -F; echo E''ND"

    def test_existing_hooks(self):
        for pc in ["PROMPT_COMMAND='echo pc=$?,${PIPESTATUS[*]};'",
                   "PROMPT_COMMAND=('echo pc=$?,${PIPESTATUS[*]}' 'PS1=\"new$ \"')"]:
            s = self.shell("PS0='zero\\n'\n" + pc)
            data = s.run("true | (exit 3)")
            self.assertEqual(marks(data), "C D;3 A B")
            self.assertRegex(data, rb"zero[\r\n]+\x1b\]133;C")
            self.assertRegex(data, rb"D;3\x07pc=3,0 3\r\n")
            self.assertEqual(output(data), "")

    def test_changed_later(self):
        s = self.shell()
        # Replaces only the first element of the array, so the last hook remains.
        s.run("PROMPT_COMMAND='true'")
        self.assertEqual(marks(s.run("false")), "C D;1 A B")
        s.run("PS1='(venv) '$PS1; PS0=")
        data = s.run("true")
        self.assertRegex(data, rb"A\x07(\x1b\[[0-9;?]*[a-z])*\(venv\) \$ \x1b\]133;B")
        self.assertEqual(marks(s.run("true")), "C D;0 A B")

    def test_strict_options_and_traps(self):
        s = self.shell("set -u; shopt -u promptvars; IFS=0123; trap 'last=x' DEBUG; unset PROMPT_COMMAND")
        self.assertEqual(marks(s.run("(exit 123)")), "C D;123 A B")
        self.assertIn("last=x", output(s.run("trap -p DEBUG")))
        self.assertNotIn(b"unbound", s.first)

    def test_redirected_stdout(self):
        s = self.shell()
        s.run("exec 3>&1 >log")
        s.run("true")
        s.run("exec >&3")
        self.assertEqual(output(s.run("cat log")), "")

    def test_exported_variables_in_child(self):
        s = self.shell("export PS1 PROMPT_COMMAND='true'")
        data = s.run("bash --norc --noprofile")
        self.assertNotIn(b"not found", data)
        self.assertEqual(marks(s.run("exit")), "D;0 A B")

    def test_scalar_prompt_command(self):
        """The branch for Bash 4.4 to 5.0, run by the installed version."""
        with open(self.snippet) as f:
            text = f.read()
        self.assertIn(">= 501", text)
        with tempfile.NamedTemporaryFile("w", suffix=".bash") as f:
            f.write(text.replace(">= 501", ">= 9999"))
            f.flush()
            for pc in ["", "PROMPT_COMMAND='echo pc=$?; # note'", "PROMPT_COMMAND='echo pc=$?;'"]:
                s = self.shell(pc, snippet=f.name)
                s.run(f"source '{f.name}'")
                data = s.run("(exit 5)")
                self.assertEqual(marks(data), "C D;5 A B")
                self.assertEqual(b"pc=5" in data, bool(pc))

    @unittest.skipUnless(os.path.exists("/usr/bin/starship"), "no starship")
    def test_starship(self):
        s = self.shell('eval "$(starship init bash)"')
        s.run("true")
        data = s.run("(exit 4)")
        self.assertEqual(marks(data), "C D;4 A B")
        self.assertEqual(output(data), "")

    @unittest.skipUnless(os.path.exists(PREEXEC), "no bash-preexec")
    def test_bash_preexec(self):
        hooks = "preexec() { echo pre; }; precmd() { echo post=$?; }"
        for before, after in [(f"source {PREEXEC}\n{hooks}", ""), ("", f"source {PREEXEC}\n{hooks}")]:
            s = self.shell(before, after)
            s.run("true")
            data = s.run("(exit 6)")
            self.assertEqual(marks(data), "C D;6 A B")
            self.assertIn(b"post=6", data)

    def test_limit_prompt_set_after_the_last_hook(self):
        s = self.shell(after="PROMPT_COMMAND+=('PS1=\"late$ \"')", wait="late[$] ")
        self.assertEqual(marks(s.run("true", "late[$] ")), "C D;0")


# MT_ZSH_ROOT is an unpacked, not installed, Zsh package: it holds usr/bin/zsh.
ZSH_ROOT = os.environ.get("MT_ZSH_ROOT", "")
if ZSH_ROOT:
    ZSH_ROOT = os.path.abspath(ZSH_ROOT)
ZSH = os.path.join(ZSH_ROOT, "usr/bin/zsh") if ZSH_ROOT else shutil.which("zsh")
PRIVATE = ""
if ZSH_ROOT:
    # Zsh ignores MODULE_PATH from the environment, so the line editor can only be loaded later.
    modules = glob.glob(os.path.join(ZSH_ROOT, "usr/lib/zsh/[0-9]*"))[0]
    functions = os.path.join(ZSH_ROOT, "usr/share/zsh/functions")
    PRIVATE = f"MODULE_PATH={shlex.quote(modules)} FPATH={shlex.quote(functions)}\nzmodload zsh/zle\nsetopt zle\n"
EOL = b"\x1b[1m\x1b[7m%\x1b[27m\x1b[1m\x1b[0m"  # What Zsh shows after output without a newline.
FZF = "/usr/share/fzf/key-bindings.zsh"


@unittest.skipUnless(ZSH, "no zsh")
class Zsh(Common, unittest.TestCase):
    """Runs zsh -f, which reads no startup files, and types a line that sources a test one."""
    snippet = f"{HERE}/multi-term.zsh"
    argv = [ZSH, "-f", "-i"]
    rcname = "rc"
    start = "source ./rc"
    quiet = PRIVATE + "PROMPT='$ '\nunset zle_bracketed_paste\n"
    two_lines = "PROMPT=$'%~\\n$ '"
    dump = "typeset -p PROMPT; print $precmd_functions $preexec_functions; typeset +f; echo E''ND"

    def check(self, s, line, code=0, out=None, mark="A B"):
        data = s.run(line)
        self.assertEqual(marks(data), f"C D;{code} {mark}".strip(), line)
        if out is not None:
            self.assertEqual(output(data), out, line)
        return data

    def test_existing_hooks(self):
        s = self.shell("precmd() { echo a=$? }; h() { echo b=$?,$pipestatus; PROMPT='new$ ' }; precmd_functions=(h)")
        data = self.check(s, "true | (exit 3)", 3, "")
        self.assertIn(b"a=3", data)
        self.assertIn(b"b=3,0 3", data)

    def test_options(self):
        for options in ["ksh_arrays sh_word_split no_unset prompt_subst prompt_bang",
                        "all_export warn_create_global no_clobber extended_glob",
                        "err_return no_multios glob_subst no_bare_glob_qual null_glob", "err_exit"]:
            s = self.shell(f"setopt {options}")
            self.assertEqual(marks(s.first), "A B", options)
            self.check(s, "echo hi", 0, "hi\n")
            if options != "err_exit":
                self.check(s, "(exit 9)", 9, "")

    def test_unset_variables(self):
        s = self.shell("setopt no_unset; unset PROMPT RPROMPT PROMPT_EOL_MARK precmd_functions preexec_functions")
        self.assertNotIn(b"not set", s.first)
        self.check(s, "print -r -- \"[$PS1]\" ${+PROMPT_EOL_MARK}", 0, "[] 1\n")
        self.check(s, "unset PROMPT PROMPT_EOL_MARK", 0)
        self.check(s, "printf x", 0, "x")
        for name in ["TERM_PROGRAM", "TERM"]:
            s = self.shell(f"unset {name}; setopt no_unset", wait="[$] ")
            self.assertNotIn(b"not set", s.first)
            self.assertEqual(marks(s.first), "" if name == "TERM_PROGRAM" else "A B")

    def test_traps(self):
        s = self.shell("setopt no_unset; TRAPZERR() { zerr+=x }; trap 'debug=$?' DEBUG; zerr=")
        self.check(s, "echo hi", 0, "hi\n")
        self.check(s, "PROMPT='foo %'", 0, "")
        self.check(s, "print -r -- \"zerr=$zerr\"", 0, "zerr=\n")
        self.check(s, "false", 1, "")
        self.check(s, "print -r -- \"zerr=$zerr\"", 0, "zerr=x\n")

    def test_missing_newline(self):
        plain = self.shell(env={"TERM_PROGRAM": "other"}, wait="[$] ")
        for eol in [None, "", "%F{red}<%?>%f", "E%"]:
            setup = "unset PROMPT_EOL_MARK" if eol is None else f"PROMPT_EOL_MARK='{eol}'"
            s = self.shell(setup)
            plain.run(setup, "[$] ")
            for line, out in [("printf x", "x"), ("printf 'a\\nb'", "a\nb"), ("echo x", "x\n")]:
                data = self.check(s, line, 0, out)
                # Apart from the marks, it looks the same as without the snippet.
                self.assertEqual(MARK.sub(b"", data), plain.run(line, "[$] .*[$] |[$] "), (eol, line))
            self.assertEqual(marks(s.run("")), "A B")
        s = self.shell()
        self.assertIn(b"D;0\x07" + EOL, s.run("printf x"))
        for option in ["prompt_sp", "prompt_cr"]:
            s = self.shell(f"setopt no_{option}")
            self.check(s, "echo x", 0, "x\n")
            self.check(s, "printf x; (exit 5)", 5, "x")
        # Changed by the command itself.
        s = self.shell()
        self.check(s, "PROMPT_EOL_MARK=mine", 0)
        self.assertIn(b"D;0\x07mine", self.check(s, "printf x", 0, "x"))
        self.check(s, "setopt no_prompt_sp", 0)
        self.check(s, "setopt prompt_sp", 0)
        self.check(s, "unset PROMPT_EOL_MARK", 0)
        self.assertIn(b"D;0\x07" + EOL, self.check(s, "printf x", 0, "x"))

    def test_signals_and_jobs(self):
        s = self.shell()
        for key, code in [(b"\x03", 130), (b"\x1a", 148)]:
            os.write(s.fd, b"echo go; sleep 60\r")
            s.read(r"go\r\n")
            os.write(s.fd, key)
            data = s.read(B)
            self.assertEqual(marks(data), f"D;{code} A B")
        self.check(s, "kill %1; wait 2>/dev/null; true", 0)

    def test_prompts(self):
        for prompt, shown in [("foo %", "foo "), ("foo %%", "foo %"), ("%", ""), ("%%%", "%"),
                              ("%B%F{blue}%~%f%b %(?..%? )%# ", None), ("%{\x1b[1m%}x%{\x1b[0m%}", None),
                              ("\nline\n$ ", None), ("a\\", "a\\"), ("$(echo sub)!", None)]:
            s = self.shell(f"PROMPT={shlex.quote(prompt)}; setopt prompt_subst")
            data = self.check(s, "true", 0, "")
            text = data.split(b"\x1b]133;A\x07")[1].split(B)[0].decode()
            self.assertNotIn("%{", text, prompt)
            if shown is not None:
                self.assertEqual(text, shown, prompt)

    def test_prompt_without_percent(self):
        s = self.shell("setopt no_prompt_percent", wait="[$] \x1b\\[K")
        for line in ["true", "setopt no_prompt_subst", "PROMPT='x$ '"]:
            data = s.run(line, "[$] .*[$] |[$] \x1b\\[K")
            self.assertEqual(marks(data), "C D;0 A")
            self.assertNotIn(b"%{", data.replace(EOL, b""))

    def test_marks_stay_out_of_files_and_children(self):
        s = self.shell("export PROMPT PROMPT_EOL_MARK=E; setopt all_export")
        data = self.check(s, "env | cat -v", 0)
        self.assertNotRegex(output(data), r"133|__multi_term")
        self.assertIn("PROMPT=$ \n", output(data))
        s = self.shell("export PROMPT")
        self.check(s, "print -r -- $PROMPT; f() { print -r -- $PS1 }; f", 0, "$ \n$ \n")
        s = self.shell()
        s.run("exec 3>&2 2>err 4>&1 >out")
        self.check(s, "true", 0, "")
        self.check(s, "false", 1, "")
        s.run("exec 2>&3 >&4")
        self.check(s, "cat -v err out", 0, "")

    def test_startup_file(self):
        self.argv, self.rcname, self.start = [ZSH, "-d", "-i"], ".zshrc", None
        s = self.shell()
        self.check(s, "echo ok", 0, "ok\n")
        self.check(s, "printf x", 0, "x")

    def test_other_terminals(self):
        # A shell started from one with marks, in a terminal that does not set TERM_PROGRAM itself.
        s = self.shell("export PROMPT PS1")
        data = s.run(f"env STY=x {ZSH} -f -i", "[$] ")
        self.assertEqual(marks(data), "C")

    def test_nested_and_replaced(self):
        s = self.shell()
        data = s.run(f"{ZSH} -f -i", "[$%] $")
        self.assertEqual(marks(data), "C")
        self.assertEqual(marks(s.run("source ./rc")), "A B")
        self.check(s, "true", 0, "")
        self.assertEqual(marks(s.run("exit 4")), "C D;4 A B")
        self.assertEqual(marks(s.run(f"exec {ZSH} -f -i", "[$%] $")), "C")

    def test_hooks_added_later(self):
        s = self.shell(after="late() { echo late; PROMPT='late$ ' }; precmd_functions+=(late)\n"
                       "other() { echo other }; preexec_functions=(other $preexec_functions other)", wait="late[$] ")
        for _ in range(2):
            data = self.check(s, "echo x", 0, "x\n")
            self.assertEqual((data.count(b"late\r\n"), data.count(b"other\r\n")), (1, 2))
        data = self.check(s, "print $precmd_functions $preexec_functions", 0)
        self.assertEqual(output(data), "__multi_term_end late __multi_term_mark other other __multi_term_start\n")

    def test_virtual_environment(self):
        """What venv's activate script does."""
        s = self.shell()
        self.check(s, "OLD=$PS1; PS1=\"(venv) $PS1\"", 0)
        s.run("")
        self.assertRegex(self.check(s, "true"), rb"A\x07\(venv\) [$] \x1b\]133;B")
        self.check(s, "PS1=$OLD", 0)
        self.check(s, "print -r -- $PS1", 0, "$ \n")

    def test_xtrace(self):
        s = self.shell()
        s.run("set -x")
        data = s.run("true")
        self.assertEqual(marks(data), "C D;0 A B")
        self.assertNotIn(b"133", MARK.sub(b"", data))

    def test_hooks_called_by_a_widget(self):
        """As fzf and other plugins do after changing the directory."""
        s = self.shell("w() { local f; for f in $precmd_functions; do $f; done; zle reset-prompt }\n"
                       "zle -N w; bindkey '^G' w")
        os.write(s.fd, b"abc\x07")
        self.assertEqual(marks(s.read(B)), "A B")
        s = self.shell("setopt no_prompt_percent\nw() { __multi_term_mark; zle reset-prompt }\n"
                       "zle -N w; bindkey '^G' w", wait="[$] ")
        os.write(s.fd, b"abc\x07")
        self.assertEqual(marks(s.read("abc")), "")

    def test_bundled_themes(self):
        for theme in ["adam2", "fade", "walters", "redhat", "elite2", "bart", "clint", "pws"]:
            s = self.shell(f"autoload -Uz promptinit; promptinit; prompt {theme}")
            self.assertEqual(marks(s.first), "A B", theme)
            self.check(s, "printf x", 0, "x")
            self.check(s, "(exit 3)", 3, "")
            os.write(s.fd, b"abc\x0c")
            self.assertIn("A B", marks(s.read(B)), theme)
            s.run("\x15")

    def test_vcs_info(self):
        s = self.shell("autoload -Uz vcs_info add-zsh-hook; setopt prompt_subst\n"
                       "add-zsh-hook precmd vcs_info; PROMPT='%~ ${vcs_info_msg_0_}$ '")
        self.check(s, "(exit 3)", 3, "")

    @unittest.skipUnless(os.path.exists("/usr/bin/starship"), "no starship")
    def test_starship(self):
        init = 'eval "$(starship init zsh)"'
        for before, after in [(init, ""), ("", init)]:
            s = self.shell(before, after)
            self.check(s, "printf x", 0, "x")
            self.assertIn(b"4", self.check(s, "(exit 4)", 4, ""))

    @unittest.skipUnless(os.path.exists(FZF), "no fzf")
    def test_fzf_bindings(self):
        s = self.shell(f"source {FZF}")
        self.check(s, "(exit 4)", 4, "")

    def test_limit_prompt_changed_while_typing(self):
        """Transient prompts and asynchronous themes: the first drawing had the marks."""
        s = self.shell("p() { PROMPT='$ ' }; precmd_functions+=(p)\n"
                       "w() { PROMPT='> '; zle reset-prompt }; zle -N zle-line-finish w")
        data = self.check(s, "true", 0, "")
        self.assertRegex(data, rb"> true")


if __name__ == "__main__":
    unittest.main(verbosity=2)
