function love.conf(t)
    t.identity = "undithered"
    t.version = "11.5"
    t.console = false

    t.window.title = "Undithered — Image & Video Dithering Studio"
    t.window.icon = "assets/icon.png"
    t.window.width = 1440
    t.window.height = 900
    t.window.minwidth = 1040
    t.window.minheight = 660
    t.window.resizable = true
    t.window.vsync = 1
    t.window.msaa = 0
    t.window.highdpi = false

    t.modules.joystick = false
    t.modules.physics = false
    t.modules.touch = false
    t.modules.video = false
    t.modules.audio = false
    t.modules.sound = false
end
