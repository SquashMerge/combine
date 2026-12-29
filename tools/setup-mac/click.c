// Sets the switch at a fraction of the main screen: click <x> <y> <0 or 1>, x and y from 0 to 1.
// It asks what is there before and after each click, since a window that was just opened may not
// have drawn its switch yet, or takes the first click only as one that brings it to the front.
#include <ApplicationServices/ApplicationServices.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

// The switch's value, or -1 if there is none at that place.
static int value_at(CGPoint at) {
  AXUIElementRef all = AXUIElementCreateSystemWide(), found = NULL;
  CFTypeRef role = NULL, value = NULL;
  int number = -1;
  if (AXUIElementCopyElementAtPosition(all, at.x, at.y, &found) == kAXErrorSuccess && found) {
    if (AXUIElementCopyAttributeValue(found, kAXRoleAttribute, &role) == kAXErrorSuccess &&
        CFEqual(role, kAXCheckBoxRole) &&
        AXUIElementCopyAttributeValue(found, kAXValueAttribute, &value) == kAXErrorSuccess &&
        CFGetTypeID(value) == CFNumberGetTypeID())
      CFNumberGetValue(value, kCFNumberIntType, &number);
  }
  if (value) CFRelease(value);
  if (role) CFRelease(role);
  if (found) CFRelease(found);
  CFRelease(all);
  return number;
}

static void click(CGPoint at) {
  CGEventType steps[] = {kCGEventMouseMoved, kCGEventLeftMouseDown, kCGEventLeftMouseUp};
  for (int i = 0; i < 3; i++) {
    CGEventRef event = CGEventCreateMouseEvent(NULL, steps[i], at, kCGMouseButtonLeft);
    CGEventPost(kCGHIDEventTap, event);
    CFRelease(event);
    usleep(200000);
  }
}

int main(int argc, char **argv) {
  if (argc != 4) return 2;
  CGRect screen = CGDisplayBounds(CGMainDisplayID());
  CGPoint at = CGPointMake(screen.size.width * atof(argv[1]), screen.size.height * atof(argv[2]));
  int wanted = atoi(argv[3]), value = -1;
  printf("the switch at %.0f, %.0f of %.0f x %.0f:", at.x, at.y, screen.size.width, screen.size.height);
  for (int tries = 0; tries < 10; tries++) {
    value = value_at(at);
    printf(" %d", value);
    if (value == wanted) break;
    // Where the switch can't be read, one click, and the checks that follow say what came of it.
    if (value != -1 || tries == 3) click(at);
    sleep(3);
  }
  printf(", wanted %d\n", wanted);
  return value != wanted && value != -1;
}
