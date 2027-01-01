import UIKit

KimiLog.install()
KimiLog.write("main: entering UIApplicationMain")

UIApplicationMain(
    CommandLine.argc,
    CommandLine.unsafeArgv,
    nil,
    NSStringFromClass(AppDelegate.self)
)
