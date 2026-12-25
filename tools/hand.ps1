# A hand for try_windows.mjs. It moves the mouse and puts a finger on the screen, and Windows passes both on
# like a person's: to whatever window lies there. Reads an order from each line ("tap 300 20") and answers it
# with a line of JSON.
#
#   powershell -File tools/hand.ps1 TITLE
#
# "look", "place", "show" and "front" are about the window of a Tauri program with that title.
param([string]$Title)
$ErrorActionPreference = "Stop"
Add-Type -ReferencedAssemblies System.Core, System.Drawing -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class Hand {
    struct Spot { public int x, y; }
    struct Box { public int left, top, right, bottom; }
    // POINTER_INFO and POINTER_TOUCH_INFO. Most of it stays empty.
#pragma warning disable 0649
    struct Pointer {
        public int kind; public uint id, frame, flags; public IntPtr device, window;
        public Spot at, fineAt, rawAt, rawFineAt;
        public uint time, history; public int data; public uint keys; public ulong counter; public int button;
    }
    struct Finger {
        public Pointer pointer; public uint flags, mask; public Box contact, rawContact; public uint orientation, pressure;
    }
#pragma warning restore 0649

    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr how);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint what, int x, int y, int data, IntPtr extra);
    [DllImport("user32.dll", SetLastError = true)] static extern bool InitializeTouchInjection(uint fingers, uint shown);
    [DllImport("user32.dll", SetLastError = true)] static extern bool InjectTouchInput(uint count, [In] Finger[] fingers);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindow(string kind, string title);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Spot at);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder name, int size);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Box box);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out Box box);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Spot at);
    [DllImport("user32.dll")] static extern bool IsZoomed(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr window, int how);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint how);

    static string title;
    static readonly Stopwatch SinceTouch = new Stopwatch();

    static IntPtr Window() {
        IntPtr window = FindWindow("Tauri Window", title);
        if (window == IntPtr.Zero) throw new Exception("There is no window " + title);
        return window;
    }

    static string Owner(IntPtr window) {
        uint id;
        GetWindowThreadProcessId(window, out id);
        try { return Process.GetProcessById((int)id).ProcessName; } catch (Exception) { return ""; }
    }

    static void Mouse(int x, int y, uint what) {
        // For half a second after a finger, Chromium takes the mouse for an echo of it.
        while (SinceTouch.IsRunning && SinceTouch.ElapsedMilliseconds < 700) Thread.Sleep(20);
        SetCursorPos(x, y);
        Thread.Sleep(30);
        if (what != 0) mouse_event(what, 0, 0, 0, IntPtr.Zero);
        Thread.Sleep(30);
    }

    static void Touch(int x, int y, uint how) {
        var finger = new Finger[1];
        finger[0].pointer.kind = 2;
        finger[0].pointer.flags = how;
        finger[0].pointer.at = new Spot { x = x, y = y };
        finger[0].contact = new Box { left = x - 8, top = y - 8, right = x + 8, bottom = y + 8 };
        finger[0].mask = 7;
        finger[0].orientation = 90;
        finger[0].pressure = 512;
        if (!InjectTouchInput(1, finger)) throw new Exception("Windows takes no finger: error " + Marshal.GetLastWin32Error());
        SinceTouch.Restart();
        Thread.Sleep(15);
    }

    // Down, along to the other place, and up.
    static void Stroke(bool finger, int x, int y, int toX, int toY) {
        const int Steps = 24;
        if (finger) Touch(x, y, 0x10006); else Mouse(x, y, 2);
        for (int i = 1; i <= Steps; i++) {
            int nowX = x + (toX - x) * i / Steps, nowY = y + (toY - y) * i / Steps;
            if (finger) Touch(nowX, nowY, 0x20006); else Mouse(nowX, nowY, 0);
        }
        if (finger) Touch(toX, toY, 0x40000); else Mouse(toX, toY, 4);
    }

    static void Tap(int x, int y) {
        Touch(x, y, 0x10006);
        for (int i = 0; i < 4; i++) Touch(x, y, 0x20006);
        Touch(x, y, 0x40000);
    }

    static string Json(bool yes) { return yes ? "true" : "false"; }

    static string Look() {
        IntPtr window = Window();
        Box box, page;
        var at = new Spot();
        GetWindowRect(window, out box);
        GetClientRect(window, out page);
        ClientToScreen(window, ref at);
        return String.Format("{{\"left\":{0},\"top\":{1},\"right\":{2},\"bottom\":{3},\"page\":{{\"left\":{4},\"top\":{5},\"right\":{6},\"bottom\":{7}}},\"maximized\":{8},\"minimized\":{9},\"inFront\":{10}}}",
            box.left, box.top, box.right, box.bottom, at.x, at.y, at.x + page.right, at.y + page.bottom,
            Json(IsZoomed(window)), Json(IsIconic(window)), Json(GetForegroundWindow() == window));
    }

    static string There(int x, int y) {
        IntPtr window = WindowFromPoint(new Spot { x = x, y = y });
        var name = new StringBuilder(200);
        GetClassName(window, name, name.Capacity);
        return String.Format("{{\"program\":\"{0}\",\"window\":\"{1}\"}}", Owner(window), name);
    }

    static void Picture(string file) {
        // What Windows has on the screen, in the size it really is.
        Box all;
        GetWindowRect(GetDesktopWindow(), out all);
        using (var image = new Bitmap(all.right, all.bottom)) {
            using (var graphics = Graphics.FromImage(image)) graphics.CopyFromScreen(0, 0, 0, 0, image.Size);
            image.Save(file, file.EndsWith(".png") ? ImageFormat.Png : ImageFormat.Jpeg);
        }
    }
    [DllImport("user32.dll")] static extern IntPtr GetDesktopWindow();

    static string Do(string[] order) {
        if (order[0] == "picture") { Picture(order[1]); return "{}"; }
        int[] n = order.Skip(1).Select(Int32.Parse).ToArray();
        switch (order[0]) {
            case "look": return Look();
            case "there": return There(n[0], n[1]);
            case "place": SetWindowPos(Window(), IntPtr.Zero, n[0], n[1], n[2], n[3], 0x14); break;
            case "show": ShowWindow(Window(), n[0]); break;
            // From now on it lies over the other windows.
            case "front": SetWindowPos(Window(), new IntPtr(-1), 0, 0, 0, 0, 0x13); break;
            case "point": Mouse(n[0], n[1], 0); break;
            case "click": Mouse(n[0], n[1], 2); Mouse(n[0], n[1], 4); break;
            case "twice": for (int i = 0; i < 2; i++) { Mouse(n[0], n[1], 2); Mouse(n[0], n[1], 4); } break;
            case "pull": Stroke(false, n[0], n[1], n[2], n[3]); break;
            case "tap": Tap(n[0], n[1]); break;
            case "slide": Stroke(true, n[0], n[1], n[2], n[3]); break;
            default: throw new Exception("What is " + order[0] + "?");
        }
        return "{}";
    }

    public static void Listen(string of) {
        title = of;
        // Counts in the screen's own pixels, also where Windows shows everything bigger.
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        bool touch = InitializeTouchInjection(1, 1);
        Console.WriteLine("{\"touch\":" + Json(touch) + "}");
        for (string line; (line = Console.ReadLine()) != null;) {
            string answer;
            try { answer = Do(line.Split(' ')); }
            catch (Exception e) { answer = "{\"wrong\":\"" + e.Message.Replace('\\', '/').Replace('"', '\'').Replace("\r", "").Replace("\n", " ") + "\"}"; }
            Console.WriteLine(answer);
        }
    }
}
'@
[Hand]::Listen($Title)
