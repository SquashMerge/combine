// Clicks at a fraction of the main screen: click <x> <y>, each from 0 to 1.
#include <ApplicationServices/ApplicationServices.h>
#include <stdlib.h>
#include <unistd.h>
int main(int argc, char **argv) {
  if (argc != 3) return 2;
  CGRect screen = CGDisplayBounds(CGMainDisplayID());
  CGPoint at = CGPointMake(screen.size.width * atof(argv[1]), screen.size.height * atof(argv[2]));
  CGEventType steps[] = {kCGEventMouseMoved, kCGEventLeftMouseDown, kCGEventLeftMouseUp};
  for (int i = 0; i < 3; i++) {
    CGEventRef event = CGEventCreateMouseEvent(NULL, steps[i], at, kCGMouseButtonLeft);
    CGEventPost(kCGHIDEventTap, event);
    CFRelease(event);
    usleep(200000);
  }
  printf("clicked at %.0f, %.0f of %.0f x %.0f\n", at.x, at.y, screen.size.width, screen.size.height);
  return 0;
}
