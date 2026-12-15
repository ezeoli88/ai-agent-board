import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { toast } from 'sonner'
import { act, renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogTitle } from '../alert-dialog'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '../dialog'
import { Sheet, SheetContent, SheetDescription, SheetTitle } from '../sheet'
import { Toaster } from '../sonner'

const onOpenChange = vi.fn()
const onInteractOutside = vi.fn()

beforeEach(() => {
  onOpenChange.mockClear()
  onInteractOutside.mockReset()
  Element.prototype.setPointerCapture = vi.fn() // sonner, on a click; jsdom has none
  window.matchMedia = vi.fn().mockReturnValue({
    matches: false,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  })
})
afterEach(() => act(() => void toast.dismiss()))

async function showToast() {
  act(() => void toast.error('Read me', { duration: Infinity }))
  await screen.findByText('Read me')
  return document.querySelector('[data-close-button]')!
}

const dialog = (
  <Dialog open onOpenChange={onOpenChange}>
    <DialogContent onInteractOutside={onInteractOutside}>
      <DialogTitle>Edit</DialogTitle>
      <DialogDescription>Body</DialogDescription>
    </DialogContent>
  </Dialog>
)

const sheet = (
  <Sheet open onOpenChange={onOpenChange}>
    <SheetContent onInteractOutside={onInteractOutside}>
      <SheetTitle>Edit</SheetTitle>
      <SheetDescription>Body</SheetDescription>
    </SheetContent>
  </Sheet>
)

describe('Toasts over a modal', () => {
  describe.each([
    ['dialog', dialog],
    ['sheet', sheet],
  ])('a %s', (name, modal) => {
    const renderModal = () => {
      renderWithProviders(
        <>
          {modal}
          <Toaster closeButton />
        </>,
      )
      return showToast()
    }
    const clickOutside = (user: ReturnType<typeof userEvent.setup>) =>
      user.click(document.querySelector(`[data-slot="${name}-overlay"]`)!)

    it('stays open when a toast is clicked or dismissed', async () => {
      const user = userEvent.setup()
      const close = await renderModal()
      await user.click(screen.getByText('Read me'))
      await user.click(close)
      await waitFor(() => expect(screen.queryByText('Read me')).not.toBeInTheDocument())
      expect(onOpenChange).not.toHaveBeenCalled()
      expect(onInteractOutside).toHaveBeenCalledTimes(2)
    })

    it('closes as always from anywhere else outside and with Escape', async () => {
      const user = userEvent.setup()
      await renderModal()
      await clickOutside(user)
      expect(onOpenChange).toHaveBeenLastCalledWith(false)
      onOpenChange.mockClear()
      await user.keyboard('{Escape}')
      expect(onOpenChange).toHaveBeenLastCalledWith(false)
    })

    it('can still be kept open by its own handler', async () => {
      onInteractOutside.mockImplementation((event: Event) => event.preventDefault())
      const user = userEvent.setup()
      await renderModal()
      await clickOutside(user)
      expect(onInteractOutside).toHaveBeenCalledTimes(1)
      expect(onOpenChange).not.toHaveBeenCalled()
    })
  })

  it('an alert dialog stays open, and the toast can be dismissed', async () => {
    const user = userEvent.setup()
    renderWithProviders(
      <>
        <AlertDialog open onOpenChange={onOpenChange}>
          <AlertDialogContent>
            <AlertDialogTitle>Delete?</AlertDialogTitle>
            <AlertDialogDescription>Body</AlertDialogDescription>
          </AlertDialogContent>
        </AlertDialog>
        <Toaster closeButton />
      </>,
    )
    await user.click(await showToast())
    await waitFor(() => expect(screen.queryByText('Read me')).not.toBeInTheDocument())
    expect(onOpenChange).not.toHaveBeenCalled()
  })
})
