using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Threading;

// The tray only needs the state of one gesture while the engine is stopped.
sealed class WinTap
{
    public const int LeftWin = 0x5B;
    public const int RightWin = 0x5C;
    enum State { Up, Bare, Chord }
    State state;
    public bool Held { get { return state != State.Up; } }

    public bool ReleaseIsTap(int key, bool down, bool eligible)
    {
        if (key != LeftWin)
        {
            if (Held) state = State.Chord;
            return false;
        }
        if (down)
        {
            if (!Held || !eligible) state = eligible ? State.Bare : State.Chord;
            return false;
        }
        bool tap = state == State.Bare && eligible;
        state = State.Up;
        return tap;
    }
}

sealed class WincastShortcut : IDisposable
{
    const int KeyboardHook = 13, Injected = 0x10, KeyUp = 0x80;
    const int VkPacket = 0xE7;
    const uint InputKeyboard = 1, Extended = 1, Release = 2;
    const ushort MaskKey = 0xE8;
    const long ReleaseTagPrefix64 = 0x4D575455L << 32;
    const long ReleaseTagMask64 = unchecked((long)0xFFFFFFFF00000000UL);
    const uint ReleaseGenMask64 = 0xFFFFFFFFU;
    const string DefaultBareWinMessage = "Wincast_Toggle";

    readonly Hook callback;
    readonly IntPtr hook;
    readonly uint toggle;
    readonly WinTap gesture = new WinTap();
    readonly HashSet<int> heldKeys = new HashSet<int>();
    uint winPressGen;
    int pendingSyntheticWinUp;

    public WincastShortcut(string messageName)
    {
        if (String.IsNullOrWhiteSpace(messageName))
            throw new ArgumentException("Bare Win message must not be empty.", "messageName");
        toggle = RegisterWindowMessage(messageName.Trim());
        if (toggle == 0) throw new Win32Exception();
        callback = OnKey;
        hook = SetWindowsHookEx(KeyboardHook, callback, GetModuleHandle(null), 0);
        if (hook == IntPtr.Zero) throw new Win32Exception();
    }

    public void Dispose()
    {
        UnhookWindowsHookEx(hook);
        GC.KeepAlive(callback);
    }

    public static string ReadBareWinMessage(string configPath)
    {
        if (String.IsNullOrEmpty(configPath)) return DefaultBareWinMessage;
        string result = DefaultBareWinMessage;
        bool topLevel = true;
        bool inInput = false;
        try
        {
            if (!File.Exists(configPath)) return DefaultBareWinMessage;
            foreach (string rawLine in File.ReadLines(configPath))
            {
                string line = StripComment(rawLine).Trim();
                if (line.Length == 0) continue;
                if (line[0] == '[')
                {
                    topLevel = false;
                    int close = line.IndexOf(']');
                    if (close != line.Length - 1)
                    {
                        inInput = false;
                        continue;
                    }
                    string inner = UnquoteSimple(line.Substring(1, close - 1).Trim());
                    inInput = String.Equals(inner, "input", StringComparison.Ordinal);
                    continue;
                }
                int equals = FindUnquoted(line, '=');
                if (equals < 0) continue;
                string rawKey = line.Substring(0, equals).Trim();
                string value = line.Substring(equals + 1).Trim();
                if (inInput)
                {
                    string key = UnquoteSimple(rawKey);
                    if (String.Equals(key, "bare_win_message", StringComparison.Ordinal))
                        TryParseTomlString(value, ref result);
                }
                else if (topLevel)
                {
                    int dot = FindUnquoted(rawKey, '.');
                    if (dot >= 0)
                    {
                        string prefix = UnquoteSimple(rawKey.Substring(0, dot).Trim());
                        string suffix = UnquoteSimple(rawKey.Substring(dot + 1).Trim());
                        if (String.Equals(prefix, "input", StringComparison.Ordinal) &&
                            String.Equals(suffix, "bare_win_message", StringComparison.Ordinal))
                            TryParseTomlString(value, ref result);
                    }
                    else if (String.Equals(UnquoteSimple(rawKey), "input", StringComparison.Ordinal)
                        && value.Length >= 2 && value[0] == '{' && value[value.Length - 1] == '}')
                    {
                        TryParseInlineInputTable(value.Substring(1, value.Length - 2), ref result);
                    }
                }
            }
        }
        catch (Exception)
        {
            return DefaultBareWinMessage;
        }
        return result.Trim();
    }

    static bool IsTrackable(int key)
    {
        return key > 0 && key != VkPacket && key < 0xFF;
    }

    static IntPtr MakeReleaseTag(uint generation)
    {
        return new IntPtr(ReleaseTagPrefix64 | (long)(generation & ReleaseGenMask64));
    }

    static bool TryDecodeReleaseTag(IntPtr extra, out uint generation)
    {
        long raw = extra.ToInt64();
        if ((raw & ReleaseTagMask64) == ReleaseTagPrefix64)
        {
            generation = (uint)(raw & ReleaseGenMask64);
            return true;
        }
        generation = 0;
        return false;
    }

    static bool EngineRunning()
    {
        Mutex engine;
        try
        {
            if (!Mutex.TryOpenExisting(@"Local\MotionWM_SingleInstance_V1", MutexRights.Synchronize, out engine))
                return false;
            engine.Dispose();
            return true;
        }
        catch (UnauthorizedAccessException) { return true; }
    }

    static bool NoModifiers()
    {
        return GetAsyncKeyState(0x10) >= 0 && GetAsyncKeyState(0x11) >= 0
            && GetAsyncKeyState(0x12) >= 0 && GetAsyncKeyState(WinTap.RightWin) >= 0;
    }

    bool NoOtherKeysHeld()
    {
        if (heldKeys.Count == 0) return true;
        heldKeys.RemoveWhere(k => !IsTrackable(k) || GetAsyncKeyState(k) >= 0);
        return heldKeys.Count == 0;
    }

    IntPtr OnKey(int code, IntPtr message, IntPtr data)
    {
        if (code >= 0)
        {
            int key = Marshal.ReadInt32(data);
            if (!IsTrackable(key))
                return CallNextHookEx(IntPtr.Zero, code, message, data);

            int flags = Marshal.ReadInt32(data, 8);
            bool down = (flags & KeyUp) == 0;
            if ((flags & Injected) != 0)
            {
                uint injectedGen;
                if (key == WinTap.LeftWin && !down
                    && TryDecodeReleaseTag(Marshal.ReadIntPtr(data, 16), out injectedGen))
                {
                    if (pendingSyntheticWinUp > 0) --pendingSyntheticWinUp;
                    if (injectedGen != (winPressGen & ReleaseGenMask64)
                        || gesture.Held
                        || heldKeys.Contains(WinTap.RightWin))
                        return new IntPtr(1);
                }
            }
            else
            {
                if (down && key == WinTap.LeftWin)
                    winPressGen = unchecked(winPressGen + 1U);

                if (key != WinTap.LeftWin)
                {
                    if (down) heldKeys.Add(key);
                    else heldKeys.Remove(key);
                }
                if (key == WinTap.LeftWin || gesture.Held)
                {
                    bool eligible = key == WinTap.LeftWin && NoModifiers() && NoOtherKeysHeld() && !EngineRunning();
                    if (gesture.ReleaseIsTap(key, down, eligible) && Toggle())
                        return new IntPtr(1);
                }
            }
        }
        return CallNextHookEx(IntPtr.Zero, code, message, data);
    }

    bool Toggle()
    {
        IntPtr receiver = FindWindowEx(new IntPtr(-3), IntPtr.Zero, "WincastMessageWindow", "Wincast");
        if (receiver == IntPtr.Zero)
            return false;

        // Match the engine's Start mask. Queue the mask and synthetic Win release
        // BEFORE posting toggle so an elevated launcher cannot steal foreground
        // ahead of SendInput. Pass through the physical release unless accepted.
        uint releaseGen = winPressGen;
        ++pendingSyntheticWinUp;
        var inputs = new[] {
            new Input { Type = InputKeyboard, Key = MaskKey },
            new Input { Type = InputKeyboard, Key = MaskKey, Flags = Release },
            new Input { Type = InputKeyboard, Key = WinTap.LeftWin, Scan = WinTap.LeftWin,
                Flags = Extended | Release, Extra = MakeReleaseTag(releaseGen) }
        };
        int size = Marshal.SizeOf(typeof(Input));
        uint sent = SendInput(3, inputs, size);
        if (sent == 1) SendInput(1, new[] { inputs[1] }, size);
        if (sent != 3)
        {
            if (pendingSyntheticWinUp > 0) --pendingSyntheticWinUp;
            return false;
        }
        return PostMessage(receiver, toggle, IntPtr.Zero, IntPtr.Zero);
    }

    static void TryParseInlineInputTable(string body, ref string result)
    {
        int start = 0;
        char quote = '\0';
        for (int i = 0; i <= body.Length; ++i)
        {
            if (i < body.Length)
            {
                char c = body[i];
                if (quote == '\0')
                {
                    if (c == '"' || c == '\'') { quote = c; continue; }
                    if (c != ',') continue;
                }
                else if (quote == '"')
                {
                    if (c == '\\') { ++i; continue; }
                    if (c == '"') quote = '\0';
                    continue;
                }
                else
                {
                    if (c == '\'') quote = '\0';
                    continue;
                }
            }
            string entry = body.Substring(start, i - start).Trim();
            start = i + 1;
            int eq = FindUnquoted(entry, '=');
            if (eq < 0) continue;
            string key = UnquoteSimple(entry.Substring(0, eq).Trim());
            if (String.Equals(key, "bare_win_message", StringComparison.Ordinal))
                TryParseTomlString(entry.Substring(eq + 1).Trim(), ref result);
        }
    }

    static void TryParseTomlString(string value, ref string result)
    {
        if (value.Length < 2) return;
        char q = value[0];
        if ((q != '"' && q != '\'') || value[value.Length - 1] != q) return;
        if (value.Length >= 6 && value[1] == q && value[2] == q) return;
        string inner = value.Substring(1, value.Length - 2);
        if (q == '\'')
        {
            result = inner;
            return;
        }
        var sb = new System.Text.StringBuilder(inner.Length);
        for (int i = 0; i < inner.Length; ++i)
        {
            char c = inner[i];
            if (c != '\\') { sb.Append(c); continue; }
            if (++i >= inner.Length) return;
            switch (inner[i])
            {
                case 'b': sb.Append('\b'); break;
                case 't': sb.Append('\t'); break;
                case 'n': sb.Append('\n'); break;
                case 'f': sb.Append('\f'); break;
                case 'r': sb.Append('\r'); break;
                case '"': sb.Append('"'); break;
                case '\\': sb.Append('\\'); break;
                case 'u':
                    if (i + 4 >= inner.Length) return;
                    int u4;
                    if (!Int32.TryParse(inner.Substring(i + 1, 4), System.Globalization.NumberStyles.HexNumber,
                        System.Globalization.CultureInfo.InvariantCulture, out u4)) return;
                    if (u4 >= 0xD800 && u4 <= 0xDFFF) return;
                    sb.Append((char)u4);
                    i += 4;
                    break;
                case 'U':
                    if (i + 8 >= inner.Length) return;
                    int u8;
                    if (!Int32.TryParse(inner.Substring(i + 1, 8), System.Globalization.NumberStyles.HexNumber,
                        System.Globalization.CultureInfo.InvariantCulture, out u8)) return;
                    if (u8 < 0 || u8 > 0x10FFFF || (u8 >= 0xD800 && u8 <= 0xDFFF)) return;
                    sb.Append(Char.ConvertFromUtf32(u8));
                    i += 8;
                    break;
                default: return;
            }
        }
        result = sb.ToString();
    }

    static string StripComment(string line)
    {
        if (line == null) return "";
        char quote = '\0';
        for (int i = 0; i < line.Length; ++i)
        {
            char c = line[i];
            if (quote == '\0')
            {
                if (c == '#') return line.Substring(0, i);
                if (c == '"' || c == '\'') quote = c;
            }
            else if (quote == '"')
            {
                if (c == '\\') { ++i; continue; }
                if (c == '"') quote = '\0';
            }
            else if (c == '\'')
            {
                quote = '\0';
            }
        }
        return line;
    }

    static int FindUnquoted(string s, char target)
    {
        char quote = '\0';
        for (int i = 0; i < s.Length; ++i)
        {
            char c = s[i];
            if (quote == '\0')
            {
                if (c == target) return i;
                if (c == '"' || c == '\'') quote = c;
            }
            else if (quote == '"')
            {
                if (c == '\\') { ++i; continue; }
                if (c == '"') quote = '\0';
            }
            else if (c == '\'')
            {
                quote = '\0';
            }
        }
        return -1;
    }

    static string UnquoteSimple(string value)
    {
        if (value.Length >= 2)
        {
            char q = value[0];
            if ((q == '"' || q == '\'') && value[value.Length - 1] == q)
                return value.Substring(1, value.Length - 2);
        }
        return value;
    }

    // The x64 INPUT union includes space for MOUSEINPUT.
    [StructLayout(LayoutKind.Explicit, Size = 40)]
    struct Input
    {
        [FieldOffset(0)] public uint Type;
        [FieldOffset(8)] public ushort Key;
        [FieldOffset(10)] public ushort Scan;
        [FieldOffset(12)] public uint Flags;
        [FieldOffset(24)] public IntPtr Extra;
    }

    delegate IntPtr Hook(int code, IntPtr message, IntPtr data);
    [DllImport("kernel32", CharSet = CharSet.Unicode)] static extern IntPtr GetModuleHandle(string name);
    [DllImport("user32", CharSet = CharSet.Unicode, SetLastError = true)] static extern uint RegisterWindowMessage(string name);
    [DllImport("user32", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr SetWindowsHookEx(int id, Hook callback, IntPtr module, uint thread);
    [DllImport("user32")] static extern bool UnhookWindowsHookEx(IntPtr hook);
    [DllImport("user32")] static extern IntPtr CallNextHookEx(IntPtr hook, int code, IntPtr msg, IntPtr data);
    [DllImport("user32")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string className, string title);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32")] static extern uint SendInput(uint count, Input[] inputs, int size);
}
