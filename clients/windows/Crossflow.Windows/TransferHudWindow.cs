using System.Runtime.InteropServices;

namespace Crossflow.Windows;

/// <summary>
/// Lightweight, zero-focus-stealing Win32 floating progress HUD anchored at the
/// bottom-right of the primary work area. Stays visible above all windows even when
/// the Crossflow main window is hidden in the system tray, and NEVER activates or
/// steals keyboard focus from Explorer, Desktop, or chat apps during in-place paste.
/// </summary>
internal sealed class TransferHudWindow : IDisposable
{
    private const uint WS_POPUP = 0x80000000;
    private const uint WS_CLIPCHILDREN = 0x02000000;
    private const uint WS_EX_TOPMOST = 0x00000008;
    private const uint WS_EX_TOOLWINDOW = 0x00000080;
    private const uint WS_EX_NOACTIVATE = 0x08000000;

    private const int SW_HIDE = 0;
    private const int SW_SHOWNOACTIVATE = 4;
    private const uint SWP_NOACTIVATE = 0x0010;
    private const uint SWP_SHOWWINDOW = 0x0040;
    private static readonly IntPtr HWND_TOPMOST = new(-1);

    private const uint WM_PAINT = 0x000F;
    private const uint WM_ERASEBKGND = 0x0014;
    private const uint WM_MOUSEACTIVATE = 0x0021;
    private const uint WM_MOUSEMOVE = 0x0200;
    private const uint WM_LBUTTONUP = 0x0202;
    private const uint WM_MOUSELEAVE = 0x02A3;
    private const uint WM_TIMER = 0x0113;
    private const int MA_NOACTIVATE = 3;
    private const nuint TIMER_AUTO_HIDE = 1;

    private const uint SPI_GETWORKAREA = 0x0030;
    private const int DWMWA_WINDOW_CORNER_PREFERENCE = 33;
    private const int DWMWCP_ROUND = 2;
    private const int TRANSPARENT = 1;
    private const int CLEARTYPE_QUALITY = 5;
    private const uint DT_LEFT = 0x00000000;
    private const uint DT_CENTER = 0x00000001;
    private const uint DT_VCENTER = 0x00000004;
    private const uint DT_SINGLELINE = 0x00000020;
    private const uint DT_END_ELLIPSIS = 0x00008000;
    private const uint DT_NOPREFIX = 0x00000800;
    private const uint TME_LEAVE = 0x00000002;
    private const int SRCCOPY = 0x00CC0020;

    private const string WindowClassName = "CrossflowTransferHudClass";

    private delegate IntPtr WndProcDelegate(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);

    private readonly WndProcDelegate wndProcDelegate;
    private readonly Action onCancel;
    private readonly Action<string> onOpenFolder;
    private IntPtr hwnd;
    private bool visible;
    private bool disposed;
    private bool hoverButton;
    private bool trackingLeave;
    private RECT actionButtonRect;
    private TransferStatusInfo? current;
    private string? lastFinishedKey;

    internal TransferHudWindow(Action onCancel, Action<string> onOpenFolder)
    {
        this.onCancel = onCancel;
        this.onOpenFolder = onOpenFolder;
        wndProcDelegate = WndProc;
        EnsureCreated();
    }

    internal void Update(TransferStatusInfo? xfer)
    {
        if (disposed) return;

        if (xfer is null)
        {
            current = null;
            lastFinishedKey = null;
            Hide();
            return;
        }

        bool isActive = xfer.State == "active";
        string key = $"{xfer.Direction}|{xfer.State}|{xfer.Purpose}|{xfer.Name}|{xfer.FilesTotal}|{xfer.BytesTotal}|{xfer.Error}";

        // Don't keep re-showing an already auto-hidden completed banner until a new transfer starts.
        if (!isActive && key == lastFinishedKey && !visible)
        {
            return;
        }

        current = xfer;
        EnsureCreated();
        if (hwnd == IntPtr.Zero) return;

        if (isActive)
        {
            lastFinishedKey = null;
            KillTimer(hwnd, TIMER_AUTO_HIDE);
            ShowNoActivate();
        }
        else
        {
            bool isNewFinish = key != lastFinishedKey;
            lastFinishedKey = key;
            if (isNewFinish)
            {
                ShowNoActivate();
                uint delayMs = xfer.State == "failed" ? 3800u : 2400u;
                SetTimer(hwnd, TIMER_AUTO_HIDE, delayMs, IntPtr.Zero);
            }
        }

        if (visible)
        {
            InvalidateRect(hwnd, IntPtr.Zero, false);
        }
    }

    private void EnsureCreated()
    {
        if (hwnd != IntPtr.Zero || disposed) return;

        IntPtr hInstance = GetModuleHandleW(null);
        var wc = new WNDCLASSEXW
        {
            cbSize = (uint)Marshal.SizeOf<WNDCLASSEXW>(),
            lpfnWndProc = Marshal.GetFunctionPointerForDelegate(wndProcDelegate),
            hInstance = hInstance,
            hCursor = LoadCursorW(IntPtr.Zero, new IntPtr(32512)), // IDC_ARROW
            lpszClassName = WindowClassName
        };
        RegisterClassExW(ref wc);

        hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            WindowClassName,
            "Crossflow Transfer",
            WS_POPUP | WS_CLIPCHILDREN,
            0, 0, 340, 82,
            IntPtr.Zero, IntPtr.Zero, hInstance, IntPtr.Zero);

        if (hwnd != IntPtr.Zero)
        {
            int pref = DWMWCP_ROUND;
            _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, ref pref, sizeof(int));
        }
    }

    private void ShowNoActivate()
    {
        if (hwnd == IntPtr.Zero) return;
        double scale = GetScale();
        int width = (int)Math.Round(344 * scale);
        int height = (int)Math.Round(82 * scale);
        int margin = (int)Math.Round(16 * scale);

        RECT work = default;
        if (!SystemParametersInfoW(SPI_GETWORKAREA, 0, ref work, 0))
        {
            work = new RECT { Left = 0, Top = 0, Right = 1920, Bottom = 1040 };
        }
        int x = work.Right - width - margin;
        int y = work.Bottom - height - margin;

        SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        if (!visible)
        {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            visible = true;
        }
    }

    private void Hide()
    {
        if (hwnd == IntPtr.Zero) return;
        KillTimer(hwnd, TIMER_AUTO_HIDE);
        if (visible)
        {
            ShowWindow(hwnd, SW_HIDE);
            visible = false;
            hoverButton = false;
            trackingLeave = false;
        }
    }

    private double GetScale()
    {
        uint dpi = hwnd != IntPtr.Zero ? GetDpiForWindow(hwnd) : 96;
        return dpi > 0 ? dpi / 96.0 : 1.0;
    }

    private IntPtr WndProc(IntPtr h, uint msg, IntPtr wParam, IntPtr lParam)
    {
        switch (msg)
        {
            case WM_MOUSEACTIVATE:
                return new IntPtr(MA_NOACTIVATE);

            case WM_ERASEBKGND:
                return new IntPtr(1);

            case WM_TIMER:
                if (wParam == (IntPtr)TIMER_AUTO_HIDE)
                {
                    Hide();
                }
                return IntPtr.Zero;

            case WM_MOUSEMOVE:
                {
                    int mx = (short)(lParam.ToInt64() & 0xFFFF);
                    int my = (short)((lParam.ToInt64() >> 16) & 0xFFFF);
                    bool nowHover = HasActionButton() && PtInRect(actionButtonRect, mx, my);
                    if (nowHover != hoverButton)
                    {
                        hoverButton = nowHover;
                        InvalidateRect(h, IntPtr.Zero, false);
                    }
                    if (!trackingLeave)
                    {
                        var tme = new TRACKMOUSEEVENT
                        {
                            cbSize = (uint)Marshal.SizeOf<TRACKMOUSEEVENT>(),
                            dwFlags = TME_LEAVE,
                            hwndTrack = h
                        };
                        TrackMouseEvent(ref tme);
                        trackingLeave = true;
                    }
                    return IntPtr.Zero;
                }

            case WM_MOUSELEAVE:
                trackingLeave = false;
                if (hoverButton)
                {
                    hoverButton = false;
                    InvalidateRect(h, IntPtr.Zero, false);
                }
                return IntPtr.Zero;

            case WM_LBUTTONUP:
                {
                    int mx = (short)(lParam.ToInt64() & 0xFFFF);
                    int my = (short)((lParam.ToInt64() >> 16) & 0xFFFF);
                    if (HasActionButton() && PtInRect(actionButtonRect, mx, my) && current is { } xfer)
                    {
                        if (xfer.State == "active")
                        {
                            onCancel();
                        }
                        else if (xfer.State == "completed" && !string.IsNullOrWhiteSpace(xfer.SavedDir))
                        {
                            onOpenFolder(xfer.SavedDir);
                            Hide();
                        }
                    }
                    return IntPtr.Zero;
                }

            case WM_PAINT:
                PaintWindow(h);
                return IntPtr.Zero;
        }
        return DefWindowProcW(h, msg, wParam, lParam);
    }

    private bool HasActionButton() =>
        current is { } xfer && (xfer.State == "active" || (xfer.State == "completed" && !string.IsNullOrWhiteSpace(xfer.SavedDir)));

    private void PaintWindow(IntPtr h)
    {
        IntPtr hdc = BeginPaint(h, out PAINTSTRUCT ps);
        if (hdc == IntPtr.Zero) return;

        try
        {
            GetClientRect(h, out RECT rc);
            int w = Math.Max(1, rc.Right - rc.Left);
            int hgt = Math.Max(1, rc.Bottom - rc.Top);

            IntPtr memDc = CreateCompatibleDC(hdc);
            IntPtr bmp = CreateCompatibleBitmap(hdc, w, hgt);
            IntPtr oldBmp = SelectObject(memDc, bmp);

            try
            {
                DrawHud(memDc, w, hgt);
                BitBlt(hdc, 0, 0, w, hgt, memDc, 0, 0, SRCCOPY);
            }
            finally
            {
                SelectObject(memDc, oldBmp);
                DeleteObject(bmp);
                DeleteDC(memDc);
            }
        }
        finally
        {
            EndPaint(h, ref ps);
        }
    }

    private void DrawHud(IntPtr dc, int w, int h)
    {
        double s = GetScale();
        int px(double v) => (int)Math.Round(v * s);

        // Clean light-mode floating card palette matching Crossflow's UI aesthetic
        uint bgColor = Rgb(0xFF, 0xFF, 0xFF);
        uint borderColor = Rgb(0xDC, 0xE1, 0xEA);
        uint titleColor = Rgb(0x11, 0x18, 0x27);
        uint subColor = Rgb(0x64, 0x74, 0x8B);
        uint trackColor = Rgb(0xE8, 0xEE, 0xF7);
        uint btnBg = hoverButton ? Rgb(0xE2, 0xE8, 0xF0) : Rgb(0xF1, 0xF5, 0xF9);
        uint btnBorder = Rgb(0xCB, 0xD5, 0xE1);

        var xfer = current;
        uint accentColor = xfer?.State switch
        {
            "completed" => Rgb(0x16, 0xA3, 0x4A),
            "failed" => Rgb(0xDC, 0x26, 0x26),
            "cancelled" => Rgb(0x94, 0xA3, 0xB8),
            _ => Rgb(0x25, 0x63, 0xEB)
        };

        // Fill card background + crisp 1px border
        FillSolidRect(dc, new RECT { Left = 0, Top = 0, Right = w, Bottom = h }, bgColor);
        IntPtr borderBrush = CreateSolidBrush(borderColor);
        var outerRc = new RECT { Left = 0, Top = 0, Right = w, Bottom = h };
        FrameRect(dc, ref outerRc, borderBrush);
        DeleteObject(borderBrush);

        if (xfer is null) return;

        bool isPaste = string.Equals(xfer.Purpose, "paste", StringComparison.OrdinalIgnoreCase);
        double pct = xfer.BytesTotal > 0
            ? Math.Clamp(xfer.BytesDone * 100.0 / xfer.BytesTotal, 0.0, 100.0)
            : (xfer.State == "completed" ? 100.0 : 0.0);

        string title = xfer.State switch
        {
            "active" => (xfer.Direction == "sending" ? "正在发送：" : (isPaste ? "正在粘贴：" : "正在接收：")) + xfer.Name,
            "completed" => xfer.Direction == "sending"
                ? $"已发送：{xfer.Name}"
                : (isPaste ? $"已粘贴：{xfer.Name}" : $"已接收：{xfer.Name}"),
            "cancelled" => $"已取消：{xfer.Name}",
            _ => $"传输失败：{xfer.Name}"
        };

        string speedSuffix = xfer.BytesPerSec > 0 ? $" · {FormatBytes(xfer.BytesPerSec)}/s" : "";
        string fileSuffix = xfer.FilesTotal > 1 ? $"（{xfer.FilesDone}/{xfer.FilesTotal}）" : "";
        string detail = xfer.State switch
        {
            "active" => $"{FormatBytes(xfer.BytesDone)} / {FormatBytes(xfer.BytesTotal)} · {pct:0}%{speedSuffix}{fileSuffix}",
            "completed" => xfer.Direction == "sending"
                ? $"{FormatBytes(xfer.BytesTotal)} · 已发送完成"
                : (isPaste ? $"{FormatBytes(xfer.BytesTotal)} · 已粘贴到当前位置" : $"已保存至 {xfer.SavedDir ?? "接收目录"}"),
            "cancelled" => "已清理临时缓存",
            _ => xfer.Error ?? "请检查网络后重试"
        };

        int padX = px(14);
        int padY = px(11);
        bool showBtn = HasActionButton();
        int btnW = showBtn ? px(52) : 0;
        int btnH = px(24);
        int textRight = showBtn ? w - padX - btnW - px(8) : w - padX;

        if (showBtn)
        {
            actionButtonRect = new RECT
            {
                Left = w - padX - btnW,
                Top = padY + px(2),
                Right = w - padX,
                Bottom = padY + px(2) + btnH
            };
        }
        else
        {
            actionButtonRect = default;
        }

        SetBkMode(dc, TRANSPARENT);

        // Title
        IntPtr titleFont = CreateFontW(-px(13), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, "Microsoft YaHei UI");
        IntPtr oldFont = SelectObject(dc, titleFont);
        SetTextColor(dc, titleColor);
        var titleRc = new RECT { Left = padX, Top = padY, Right = textRight, Bottom = padY + px(20) };
        DrawTextW(dc, title, -1, ref titleRc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(dc, oldFont);
        DeleteObject(titleFont);

        // Progress bar (always drawn; filled to 100% on completed!)
        int barTop = padY + px(26);
        int barH = Math.Max(4, px(6));
        int barRight = showBtn ? textRight : w - padX;
        var trackRc = new RECT { Left = padX, Top = barTop, Right = barRight, Bottom = barTop + barH };
        FillSolidRect(dc, trackRc, trackColor);
        int fillW = (int)Math.Round((barRight - padX) * (pct / 100.0));
        if (xfer.State == "active" && fillW < px(6)) fillW = px(6);
        if (fillW > 0)
        {
            var fillRc = new RECT { Left = padX, Top = barTop, Right = Math.Min(barRight, padX + fillW), Bottom = barTop + barH };
            FillSolidRect(dc, fillRc, accentColor);
        }

        // Detail line
        IntPtr subFont = CreateFontW(-px(11.5), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, "Microsoft YaHei UI");
        oldFont = SelectObject(dc, subFont);
        SetTextColor(dc, subColor);
        var subRc = new RECT { Left = padX, Top = barTop + barH + px(7), Right = w - padX, Bottom = h - px(8) };
        DrawTextW(dc, detail, -1, ref subRc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);

        // Optional Cancel / Open button
        if (showBtn)
        {
            FillSolidRect(dc, actionButtonRect, btnBg);
            IntPtr bBrush = CreateSolidBrush(btnBorder);
            FrameRect(dc, ref actionButtonRect, bBrush);
            DeleteObject(bBrush);
            SetTextColor(dc, titleColor);
            string btnText = xfer.State == "active" ? "取消" : "打开";
            var btnTextRc = actionButtonRect;
            DrawTextW(dc, btnText, -1, ref btnTextRc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        }

        SelectObject(dc, oldFont);
        DeleteObject(subFont);
    }

    private static void FillSolidRect(IntPtr dc, RECT rc, uint color)
    {
        IntPtr brush = CreateSolidBrush(color);
        FillRect(dc, ref rc, brush);
        DeleteObject(brush);
    }

    private static bool PtInRect(RECT rc, int x, int y) =>
        x >= rc.Left && x < rc.Right && y >= rc.Top && y < rc.Bottom;

    private static uint Rgb(byte r, byte g, byte b) => (uint)(r | (g << 8) | (b << 16));

    private static string FormatBytes(ulong bytes) => bytes switch
    {
        >= 1024UL * 1024 * 1024 => $"{bytes / (1024.0 * 1024 * 1024):0.##} GB",
        >= 1024UL * 1024 => $"{bytes / (1024.0 * 1024):0.#} MB",
        >= 1024UL => $"{bytes / 1024.0:0.#} KB",
        _ => $"{bytes} B"
    };

    public void Dispose()
    {
        if (disposed) return;
        disposed = true;
        if (hwnd != IntPtr.Zero)
        {
            KillTimer(hwnd, TIMER_AUTO_HIDE);
            DestroyWindow(hwnd);
            hwnd = IntPtr.Zero;
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RECT
    {
        public int Left, Top, Right, Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PAINTSTRUCT
    {
        public IntPtr hdc;
        public int fErase;
        public RECT rcPaint;
        public int fRestore;
        public int fIncUpdate;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 32)]
        public byte[] rgbReserved;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WNDCLASSEXW
    {
        public uint cbSize;
        public uint style;
        public IntPtr lpfnWndProc;
        public int cbClsExtra;
        public int cbWndExtra;
        public IntPtr hInstance;
        public IntPtr hIcon;
        public IntPtr hCursor;
        public IntPtr hbrBackground;
        public string? lpszMenuName;
        public string lpszClassName;
        public IntPtr hIconSm;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct TRACKMOUSEEVENT
    {
        public uint cbSize;
        public uint dwFlags;
        public IntPtr hwndTrack;
        public uint dwHoverTime;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandleW(string? lpModuleName);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(ref WNDCLASSEXW lpwcx);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(
        uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
        int x, int y, int nWidth, int nHeight,
        IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);

    [DllImport("user32.dll")]
    private static extern bool DestroyWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

    [DllImport("user32.dll")]
    private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

    [DllImport("user32.dll")]
    private static extern bool InvalidateRect(IntPtr hWnd, IntPtr lpRect, bool bErase);

    [DllImport("user32.dll")]
    private static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    private static extern IntPtr BeginPaint(IntPtr hWnd, out PAINTSTRUCT lpPaint);

    [DllImport("user32.dll")]
    private static extern bool EndPaint(IntPtr hWnd, ref PAINTSTRUCT lpPaint);

    [DllImport("user32.dll")]
    private static extern IntPtr DefWindowProcW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    private static extern nuint SetTimer(IntPtr hWnd, nuint nIDEvent, uint uElapse, IntPtr lpTimerFunc);

    [DllImport("user32.dll")]
    private static extern bool KillTimer(IntPtr hWnd, nuint uIDEvent);

    [DllImport("user32.dll")]
    private static extern uint GetDpiForWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern bool SystemParametersInfoW(uint uiAction, uint uiParam, ref RECT pvParam, uint fWinIni);

    [DllImport("user32.dll")]
    private static extern IntPtr LoadCursorW(IntPtr hInstance, IntPtr lpCursorName);

    [DllImport("user32.dll")]
    private static extern bool TrackMouseEvent(ref TRACKMOUSEEVENT lpEventTrack);

    [DllImport("user32.dll")]
    private static extern int FillRect(IntPtr hDC, ref RECT lprc, IntPtr hbr);

    [DllImport("user32.dll")]
    private static extern int FrameRect(IntPtr hDC, ref RECT lprc, IntPtr hbr);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int DrawTextW(IntPtr hdc, string lpchText, int cchText, ref RECT lprc, uint format);

    [DllImport("gdi32.dll")]
    private static extern IntPtr CreateCompatibleDC(IntPtr hdc);

    [DllImport("gdi32.dll")]
    private static extern IntPtr CreateCompatibleBitmap(IntPtr hdc, int cx, int cy);

    [DllImport("gdi32.dll")]
    private static extern IntPtr SelectObject(IntPtr hdc, IntPtr h);

    [DllImport("gdi32.dll")]
    private static extern bool DeleteObject(IntPtr ho);

    [DllImport("gdi32.dll")]
    private static extern bool DeleteDC(IntPtr hdc);

    [DllImport("gdi32.dll")]
    private static extern bool BitBlt(IntPtr hdc, int x, int y, int cx, int cy, IntPtr hdcSrc, int x1, int y1, int rop);

    [DllImport("gdi32.dll")]
    private static extern IntPtr CreateSolidBrush(uint color);

    [DllImport("gdi32.dll")]
    private static extern int SetBkMode(IntPtr hdc, int mode);

    [DllImport("gdi32.dll")]
    private static extern uint SetTextColor(IntPtr hdc, uint color);

    [DllImport("gdi32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateFontW(
        int cHeight, int cWidth, int cEscapement, int cOrientation, int cWeight,
        uint bItalic, uint bUnderline, uint bStrikeOut, uint iCharSet,
        uint iOutPrecision, uint iClipPrecision, uint iQuality, uint iPitchAndFamily,
        string pszFaceName);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int dwAttribute, ref int pvAttribute, int cbAttribute);
}
