use super::*;
/// Maps an `AppEntry` to a bucket index in the curated 14-category Launchpad taxonomy:
/// - Row 1: `0: 系统应用`, `1: 系统工具`, `2: 安全插件`, `3: 文档办公`, `4: 硬件 EDA`, `5: 图像创作`, `6: 影音娱乐`
/// - Row 2: `7: 网络与远程`, `8: 云盘下载`, `9: 实用工具`, `10: 浏览器`, `11: 社交沟通`, `12: 开发工具`, `13: AI 工具`
/// - Fallback: `14: 其他` (placed as standalone top-level icons).
pub(super) fn classify_app_bucket(app: &AppEntry) -> usize {
    const SYS_APPS: usize = 0;
    const SYS_UTILS: usize = 1;
    const SECURITY: usize = 2;
    const OFFICE: usize = 3;
    const HARDWARE_EDA: usize = 4;
    const IMAGE_CREATIVE: usize = 5;
    const MEDIA: usize = 6;
    const NETWORK_REMOTE: usize = 7;
    const CLOUD_DOWNLOAD: usize = 8;
    const PRACTICAL_UTILS: usize = 9;
    const BROWSERS: usize = 10;
    const SOCIAL: usize = 11;
    const DEV_TOOLS: usize = 12;
    const AI_TOOLS: usize = 13;
    const OTHER: usize = 14;

    let name = format!(
        "{} {} {} {}",
        app.display_name.to_ascii_lowercase(),
        app.english_name.to_ascii_lowercase(),
        app.bundle_id.to_ascii_lowercase(),
        app.path.to_ascii_lowercase(),
    );
    let disp = app.display_name.as_str();
    let cat = app.category.to_ascii_lowercase();
    let is_system_path =
        app.path.starts_with("/System/Applications/") || app.path.starts_with("/System/Cryptexes/");

    // 1. Security plugins / banking controls / certificate helpers (checked first so e.g.
    //    "微信支付商户平台证书工具" never leaks into Social)
    if name.contains("securekeyboard")
        || name.contains("abcgotherlinfo")
        || name.contains("ccbmac")
        || name.contains("icbc")
        || name.contains("bocmac")
        || name.contains("cmbsecurity")
        || name.contains("alipaysecurity")
        || name.contains("certtool")
        || disp.contains("证书")
        || disp.contains("安全控件")
        || disp.contains("安全键盘")
        || disp.contains("网银")
        || disp.contains("密码控件")
    {
        return SECURITY;
    }

    // 2. Browsers (including Safari from /System/Cryptexes and multi-profile browsers)
    if name.contains("safari.app")
        || name.contains("com.apple.safari")
        || name.contains("google chrome")
        || name.contains("com.google.chrome")
        || name.contains("msedge")
        || name.contains("microsoft edge")
        || name.contains("firefox")
        || name.contains("browser.arc")
        || name.contains("company.thebrowser")
        || name.contains("brave browser")
        || name.contains("vivaldi")
        || name.contains("opera")
        || name.contains("orion")
        || name.contains("zen browser")
        || name.contains("adspower")
        || disp.contains("浏览器")
    {
        return BROWSERS;
    }

    // 3. AI Tools (chatbots, LLM harnesses, agentic IDEs, local model runners)
    if !is_system_path
        && (name.contains("antigravity")
            || name.contains("claude")
            || name.contains("chatgpt")
            || name.contains("openai")
            || name.contains("gemini")
            || name.contains("deepseek")
            || name.contains("cursor")
            || name.contains("windsurf")
            || name.contains("trae")
            || name.contains("cherry studio")
            || name.contains("cherrystudio")
            || name.contains("chatbox")
            || name.contains("lm studio")
            || name.contains("ollama")
            || name.contains("perplexity")
            || name.contains("poe.app")
            || disp.contains("豆包")
            || disp.contains("通义")
            || disp.contains("元宝")
            || disp.contains("智谱")
            || disp.contains("文心"))
    {
        return AI_TOOLS;
    }

    // 4. Hardware & EDA (PCB design, embedded & electronics tooling)
    if name.contains("jlc-assistant")
        || name.contains("lceda")
        || name.contains("easyeda")
        || name.contains("kicad")
        || name.contains("altium")
        || name.contains("arduino")
        || name.contains("stm32cube")
        || name.contains("saleae")
        || name.contains("logic 2")
        || name.contains("serial.app")
        || disp.contains("嘉立创")
        || disp.contains("立创")
        || disp.contains("eda")
        || disp.contains("EDA")
    {
        return HARDWARE_EDA;
    }

    // 5. Network, Proxy & Remote Desktop / File Transfer
    if name.contains("clash")
        || name.contains("mihomo")
        || name.contains("surge")
        || name.contains("sing-box")
        || name.contains("shadowrocket")
        || name.contains("quantumult")
        || name.contains("v2ray")
        || name.contains("tailscale")
        || name.contains("wireguard")
        || name.contains("zerotier")
        || name.contains("openvpn")
        || name.contains("tunnelblick")
        || name.contains("remote desktop")
        || name.contains("windows app")
        || name.contains("todesk")
        || name.contains("sunlogin")
        || name.contains("anydesk")
        || name.contains("teamviewer")
        || name.contains("rustdesk")
        || name.contains("parsec")
        || name.contains("filezilla")
        || name.contains("cyberduck")
        || name.contains("transmit")
        || name.contains("wireshark")
        || name.contains("egressguard")
        || disp.contains("向日葵")
        || disp.contains("远程桌面")
    {
        return NETWORK_REMOTE;
    }

    // 6. Cloud Drives & Download Managers
    if name.contains("adrive")
        || name.contains("alidrive")
        || name.contains("baidunetdisk")
        || name.contains("quarkclouddrive")
        || name.contains("clouddrive")
        || name.contains("netdisk")
        || name.contains("onedrive")
        || name.contains("dropbox")
        || name.contains("googledrive")
        || name.contains("google drive")
        || name.contains("motrix")
        || name.contains("aria2")
        || name.contains("qbittorrent")
        || name.contains("transmission")
        || name.contains("downie")
        || name.contains("folx")
        || name.contains("thunder.app")
        || name.contains("synology")
        || name.contains("ugreen")
        || disp.contains("网盘")
        || disp.contains("云盘")
        || disp.contains("智能存储")
        || disp.contains("迅雷")
        || disp.contains("极空间")
    {
        return CLOUD_DOWNLOAD;
    }

    // 7. Developer Tools (IDEs, Terminal, containers, API/DB/SSH/mini-program tools)
    if name.contains("terminal.app")
        || name.contains("com.apple.terminal")
        || name.contains("wechatwebdevtools")
        || name.contains("xcode")
        || name.contains("vscode")
        || name.contains("visual studio code")
        || name.contains("jetbrains")
        || name.contains("intellij")
        || name.contains("pycharm")
        || name.contains("webstorm")
        || name.contains("goland")
        || name.contains("clion")
        || name.contains("datagrip")
        || name.contains("rustrover")
        || name.contains("android studio")
        || name.contains("zed.app")
        || name.contains("sublime text")
        || name.contains("iterm")
        || name.contains("warp.app")
        || name.contains("ghostty")
        || name.contains("alacritty")
        || name.contains("kitty.app")
        || name.contains("termius")
        || name.contains("finalshell")
        || name.contains("jumpserver")
        || name.contains("docker")
        || name.contains("orbstack")
        || name.contains("podman")
        || name.contains("postman")
        || name.contains("apifox")
        || name.contains("insomnia")
        || name.contains("reqable")
        || name.contains("proxyman")
        || name.contains("charles")
        || name.contains("github desktop")
        || name.contains("tableplus")
        || name.contains("navicat")
        || name.contains("dbeaver")
        || name.contains("tiny rdm")
        || name.contains("fork.app")
        || name.contains("sourcetree")
        || (!is_system_path && cat == "public.app-category.developer-tools")
    {
        return DEV_TOOLS;
    }

    // 8. Social & Communication (including Mail.app)
    if name.contains("com.apple.mail")
        || app.path == "/System/Applications/Mail.app"
        || name.contains("wechat")
        || name.contains("xinwechat")
        || name.contains("wework")
        || name.contains("tencent.qq")
        || name.contains("/qq.app")
        || name.contains("dingtalk")
        || name.contains("lark")
        || name.contains("feishu")
        || name.contains("telegram")
        || name.contains("discord")
        || name.contains("slack")
        || name.contains("zoom")
        || name.contains("teams")
        || name.contains("whatsapp")
        || name.contains("spark")
        || name.contains("foxmail")
        || name.contains("thunderbird")
        || (disp.contains("微信") && !disp.contains("证书") && !disp.contains("开发者"))
        || disp.contains("钉钉")
        || disp.contains("飞书")
        || disp.contains("腾讯会议")
        || (!is_system_path && cat == "public.app-category.social-networking")
    {
        return SOCIAL;
    }

    // 9. Image & Creative Design (including Velo, Blender, Figma, Adobe, video editors)
    if name.contains("dev.velo.viewer")
        || name.contains("/velo.app")
        || name.contains("blender")
        || name.contains("figma")
        || name.contains("sketch")
        || name.contains("photoshop")
        || name.contains("illustrator")
        || name.contains("premiere")
        || name.contains("after effects")
        || name.contains("lightroom")
        || name.contains("davinci")
        || name.contains("final cut")
        || name.contains("pixelmator")
        || name.contains("affinity")
        || name.contains("capcut")
        || name.contains("gimp")
        || name.contains("inkscape")
        || name.contains("canva")
        || name.contains("cleanshot")
        || name.contains("pixpin")
        || disp.contains("剪映")
        || (!is_system_path
            && matches!(
                cat.as_str(),
                "public.app-category.graphics-design" | "public.app-category.photography"
            ))
    {
        return IMAGE_CREATIVE;
    }

    // 10. Media & Entertainment (music, video players, streaming, games)
    if !is_system_path
        && (matches!(
            cat.as_str(),
            "public.app-category.music"
                | "public.app-category.video"
                | "public.app-category.entertainment"
                | "public.app-category.games"
        ) || cat.ends_with("-games")
            || name.contains("spotify")
            || name.contains("neteasemusic")
            || name.contains("qqmusic")
            || name.contains("iina")
            || name.contains("vlc")
            || name.contains("infuse")
            || name.contains("bilibili")
            || name.contains("iqiyi")
            || name.contains("youku")
            || name.contains("steam")
            || disp.contains("音乐")
            || disp.contains("视频")
            || disp.contains("一起看")
            || disp.contains("哔哩哔哩"))
    {
        return MEDIA;
    }

    // 11. Office & Document Editing
    if !is_system_path
        && (name.contains("wps")
            || name.contains("notepadnext")
            || name.contains("microsoft word")
            || name.contains("microsoft excel")
            || name.contains("microsoft powerpoint")
            || name.contains("microsoft onenote")
            || name.contains("pages.app")
            || name.contains("numbers.app")
            || name.contains("keynote.app")
            || name.contains("notion")
            || name.contains("obsidian")
            || name.contains("typora")
            || name.contains("yuque")
            || name.contains("xmind")
            || name.contains("bear.app")
            || name.contains("craft.app")
            || name.contains("libreoffice")
            || disp.contains("语雀")
            || disp.contains("印象笔记")
            || disp.contains("有道云笔记")
            || matches!(
                cat.as_str(),
                "public.app-category.productivity"
                    | "public.app-category.business"
                    | "public.app-category.finance"
                    | "public.app-category.education"
                    | "public.app-category.books"
                    | "public.app-category.reference"
                    | "public.app-category.news"
            ))
    {
        return OFFICE;
    }

    // 12. Practical Utilities (including System Settings & App Store + everyday helper tools)
    if app.path == "/System/Applications/System Settings.app"
        || app.path == "/System/Applications/App Store.app"
        || name.contains("adguard")
        || name.contains("1password")
        || name.contains("bitwarden")
        || name.contains("keepass")
        || name.contains("raycast")
        || name.contains("alfred")
        || name.contains("keka")
        || name.contains("unarchiver")
        || name.contains("bartender")
        || name.contains("betterdisplay")
        || name.contains("cleanmymac")
        || name.contains("appcleaner")
        || name.contains("pearcleaner")
        || name.contains("magpie")
        || name.contains("vorssaint")
        || name.contains("switchhosts")
        || name.contains("rectangle")
        || name.contains("magnet")
        || name.contains("karabiner")
        || name.contains("maccy")
        || name.contains("istat")
        || name.contains("bob.app")
        || name.contains("meno.app")
        || name.contains("misthub.app")
        || disp.contains("压缩")
        || (!is_system_path && cat == "public.app-category.utilities")
    {
        return PRACTICAL_UTILS;
    }

    // 13. macOS System Utilities (`/System/Applications/Utilities/*` + admin system apps)
    if is_system_path
        && (app.is_utility
            || app.path == "/System/Applications/Time Machine.app"
            || app.path == "/System/Applications/Mission Control.app"
            || app.path == "/System/Applications/Automator.app"
            || app.path == "/System/Applications/Image Capture.app")
    {
        // Keep Activity Monitor in System Apps if preferred? Standard macOS puts Utilities in System Tools.
        return SYS_UTILS;
    }

    // 14. Remaining built-in macOS System Apps
    if is_system_path {
        return SYS_APPS;
    }

    OTHER
}
